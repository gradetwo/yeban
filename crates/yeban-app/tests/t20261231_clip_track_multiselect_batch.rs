//! T-FIX-2020528：编排多选批量 fade/gain、轨道批量删除、跨轨复制粘贴保持相对轨。
//! ISS-MY9PSQH9-2C7743 / ISS-MY9V0OXC-72EB0C / ISS-MY9V0PT4-BC6098。
//! 真 LivePort 窗口 + 真回调接线。

use std::cell::RefCell;
use std::rc::Rc;
use std::str::FromStr as _;

use slint::LogicalPosition;
use slint::Model as _;
use slint::platform::{Key, PointerEventButton};
use yeban_app::bridge::{TrackHeightLayout, ViewState};
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, LoopConfig};
use yeban_model::samples::demo_project;
use yeban_model::{EntityId, TrackKind};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<yeban_app::ui::MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    clips: Vec<EntityId>,
    pools: Vec<EntityId>,
}

fn ulid(n: u64) -> EntityId {
    EntityId::from_str(&format!("01MA{n:022}")).expect("ULID")
}

fn boot() -> Harness {
    let mut project = demo_project();
    let audio_template = project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .cloned()
        .expect("demo project must have audio clip template");
    for track in project.tracks.values_mut() {
        track.clips.clear();
        track.color = None;
    }
    let display_ids = project.display_track_ids();
    let mut clips = Vec::new();
    let mut pools = Vec::new();
    let mut next_placement = 1u64;
    for (track_slot, track_id) in display_ids.iter().take(3).enumerate() {
        let track = project.tracks.get_mut(track_id).expect("track");
        track.kind = TrackKind::Audio;
        for slot in 0..4usize {
            let ix = track_slot * 4 + slot;
            let clip_id = ulid(1000 + ix as u64);
            let placement_id = ulid(2000 + next_placement);
            next_placement += 1;
            let mut entry = audio_template.clone();
            entry.id = clip_id;
            entry.name = format!("Clip {ix}");
            if let ClipContent::Audio { gain_db, .. } = &mut entry.content {
                *gain_db = 0.0;
            }
            project.clip_pool.insert(clip_id, entry);
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick: slot as u64 * 3840,
                    duration_ticks: 3840,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    solo: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
            clips.push(placement_id);
            pools.push(clip_id);
        }
    }
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        yeban_app::bridge::DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        None,
        &std::collections::HashSet::new(),
    )
    .expect("project view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("main window");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    port.ui().set_show_lower_dock(false);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t2020528", "ui-test", project.clone(), 1).expect("undo"),
    ));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    host::wire_clip_scope(port.ui(), Rc::clone(&live_view), Some(Rc::clone(&undo)));
    host::wire_undo(port.ui(), &undo);
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_clip_fade(port.ui(), &undo);
    host::wire_track_select(port.ui(), &undo);
    host::wire_track_strip(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    port.ui().invoke_focus_shortcut_layer();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");
    Harness {
        port,
        undo,
        clips,
        pools,
    }
}

fn click_clip(h: &mut Harness, clip: EntityId, modifier: Option<Key>, button: PointerEventButton) {
    let id = format!("clip-{clip}-body");
    let tree = h.port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(&id)
        .unwrap_or_else(|| panic!("clip body {id} missing"));
    let b = node.bounds.expect("clip body geometry");
    let pos = LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    );
    if let Some(key) = modifier {
        h.port.window().key_press(key);
    }
    h.port.window().pointer_down(pos, button);
    h.port.window().pointer_up(pos, button);
    if let Some(key) = modifier {
        h.port.window().key_release(key);
    }
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after click");
}

fn selected(h: &Harness) -> Vec<String> {
    h.port
        .ui()
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

fn track_names(h: &Harness) -> Vec<String> {
    h.undo
        .with_project(|project| {
            project
                .display_track_ids()
                .iter()
                .map(|id| project.tracks[id].name.clone())
                .collect()
        })
        .expect("project")
}

fn ctrl_z(h: &Harness) {
    let handled = h.port.ui().invoke_key_action(
        if cfg!(target_os = "macos") {
            "z"
        } else {
            "\u{1a}"
        }
        .into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    assert!(handled, "Ctrl+Z must be accepted");
    h.port.window().request_redraw();
}

/// ISS-MY9PSQH9-2C7743：第二轨首两个相邻片段 2 选后右键不得折叠选区，
/// 批量 gain/fade 作用到两个片段（旧代码把轨索引当块索引查选中标记）。
#[test]
fn right_click_second_track_first_pair_keeps_selection_and_batch_applies() {
    let mut h = boot();
    let clips = h.clips.clone();
    let pools = h.pools.clone();
    click_clip(&mut h, clips[4], None, PointerEventButton::Left);
    click_clip(&mut h, clips[5], Some(Key::Shift), PointerEventButton::Left);
    assert_eq!(selected(&h).len(), 2);
    click_clip(&mut h, clips[4], None, PointerEventButton::Right);
    assert_eq!(
        selected(&h).len(),
        2,
        "right-click on selected member must keep both clips selected"
    );
    h.port.ui().set_arrangement_clip_context_open(false);
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[4].to_string().into(), "3.0".into());
    h.port
        .ui()
        .invoke_command_execute("clip-fade-in-beat".into());
    h.undo
        .with_project(|project| {
            for (ix, pool) in pools.iter().enumerate() {
                let ClipContent::Audio { gain_db, .. } = &project.clip_pool[pool].content else {
                    panic!("audio clip expected");
                };
                let expected = if ix == 4 || ix == 5 { 3.0 } else { 0.0 };
                assert_eq!(*gain_db, expected, "clip {ix} gain");
            }
            for (ix, placement_id) in clips.iter().enumerate() {
                let fade = project
                    .tracks
                    .values()
                    .find_map(|track| track.clips.get(placement_id).map(|p| p.fade_in_ticks))
                    .expect("placement");
                if ix == 4 || ix == 5 {
                    assert!(fade.unwrap_or(0) > 0, "clip {ix} fade-in");
                } else {
                    assert_eq!(fade, None, "clip {ix} must stay unfaded");
                }
            }
        })
        .expect("project");
}

/// ISS-MY9V0OXC-72EB0C：多选轨道批量删除（横幅按钮与 Track 菜单入口）
/// 删除全部选中轨，一步 undo 整体恢复。
#[test]
fn batch_delete_selected_tracks_via_banner_and_menu() {
    let h = boot();
    let before = track_names(&h);
    assert!(before.len() >= 4, "demo tracks: {before:?}");
    h.port.ui().invoke_track_select(0);
    h.port.ui().invoke_track_select_range(1);
    assert_eq!(h.port.ui().get_multi_selected_track_count(), 2);
    h.port.ui().invoke_batch_selected_tracks_delete();
    let after = track_names(&h);
    assert_eq!(
        after,
        before[2..].to_vec(),
        "banner batch delete must remove both selected tracks"
    );
    ctrl_z(&h);
    assert_eq!(track_names(&h), before, "single undo restores both tracks");

    // Track 菜单入口（track-delete）在多选时同样批量删除。
    h.port.ui().invoke_track_select(0);
    h.port.ui().invoke_track_select_range(1);
    assert_eq!(h.port.ui().get_multi_selected_track_count(), 2);
    h.port.ui().invoke_track_delete();
    assert_eq!(
        track_names(&h),
        before[2..].to_vec(),
        "menu delete must remove all selected tracks, not only the focused one"
    );
    ctrl_z(&h);
    assert_eq!(track_names(&h), before);
}

/// ISS-MY9V0PT4-BC6098：跨轨多选复制粘贴保持相对轨，不塌缩到聚焦轨重叠。
#[test]
fn cross_track_copy_paste_keeps_relative_tracks() {
    let mut h = boot();
    let clips = h.clips.clone();
    click_clip(&mut h, clips[0], None, PointerEventButton::Left);
    click_clip(&mut h, clips[4], Some(Key::Shift), PointerEventButton::Left);
    assert_eq!(selected(&h).len(), 2);
    h.port.ui().invoke_command_execute("edit-copy".into());
    h.port.ui().invoke_command_execute("edit-paste".into());
    h.undo
        .with_project(|project| {
            let display = project.display_track_ids();
            let names_on = |track_ix: usize| -> Vec<String> {
                let mut names: Vec<String> = project.tracks[&display[track_ix]]
                    .clips
                    .values()
                    .map(|placement| project.clip_pool[&placement.clip_id].name.clone())
                    .collect();
                names.sort();
                names
            };
            assert_eq!(
                names_on(0),
                vec!["Clip 0", "Clip 0", "Clip 1", "Clip 2", "Clip 3"],
                "Clip 0 copy must land back on its own track"
            );
            assert_eq!(
                names_on(1),
                vec!["Clip 4", "Clip 4", "Clip 5", "Clip 6", "Clip 7"],
                "Clip 4 copy must land back on its own track, not collapse"
            );
        })
        .expect("project");
    ctrl_z(&h);
    h.undo
        .with_project(|project| {
            let total: usize = project
                .display_track_ids()
                .iter()
                .map(|id| project.tracks[id].clips.len())
                .sum();
            assert_eq!(total, 12, "single undo removes both pasted clips");
        })
        .expect("project");
}

fn track_colors(h: &Harness) -> Vec<Option<String>> {
    h.undo
        .with_project(|project| {
            project
                .display_track_ids()
                .iter()
                .map(|id| project.tracks[id].color.clone())
                .collect()
        })
        .expect("project")
}

/// T-FIX-2021372 / ISS-MYCJ5BJE-D13D0C：多选 3 轨后右键其中一轨不得
/// 清选区，「更换轨道颜色」须作用于全部选中轨，一步 undo 整体恢复、
/// redo 整体重做；单选改色只改该轨。
#[test]
fn batch_track_color_applies_to_all_selected_and_undoes_in_one_step() {
    let h = boot();
    let before = track_colors(&h);
    assert!(before.len() >= 4, "demo tracks: {before:?}");
    assert!(before.iter().all(|c| c.is_none()), "colors start unset");

    h.port.ui().invoke_track_select(0);
    h.port.ui().invoke_track_select_range(2);
    assert_eq!(h.port.ui().get_multi_selected_track_count(), 3);
    // 右键落在多选集合内（第 2 轨）：选区保留，主选换到右键轨。
    h.port.ui().invoke_track_context_select(1);
    assert_eq!(
        h.port.ui().get_multi_selected_track_count(),
        3,
        "right-click on a selected member must not clear the selection"
    );
    assert_eq!(h.port.ui().get_selected_track_index(), 2);

    h.port
        .ui()
        .invoke_command_execute("track-color-cycle".into());
    let colored = track_colors(&h);
    assert_eq!(
        colored[..3],
        [
            Some("#3B82F6".to_owned()),
            Some("#3B82F6".to_owned()),
            Some("#3B82F6".to_owned())
        ],
        "batch color must land on all three selected tracks"
    );
    assert!(
        colored[3..].iter().all(|c| c.is_none()),
        "unselected tracks must stay uncolored: {colored:?}"
    );

    ctrl_z(&h);
    assert_eq!(
        track_colors(&h),
        before,
        "single undo restores all three tracks"
    );
    h.port.ui().invoke_redo_step();
    assert_eq!(
        track_colors(&h),
        colored,
        "single redo reapplies the batch color"
    );
    ctrl_z(&h);
    assert_eq!(track_colors(&h), before);

    // 单选改色只改该轨。
    h.port.ui().invoke_track_select(1);
    h.port.ui().invoke_track_context_select(1);
    assert_eq!(h.port.ui().get_multi_selected_track_count(), 1);
    h.port
        .ui()
        .invoke_command_execute("track-color-cycle".into());
    let single = track_colors(&h);
    assert_eq!(single[1], Some("#3B82F6".to_owned()));
    assert!(
        single
            .iter()
            .enumerate()
            .all(|(ix, c)| ix == 1 || c.is_none()),
        "single-select color must touch only that track: {single:?}"
    );
    ctrl_z(&h);
    assert_eq!(track_colors(&h), before);
}
