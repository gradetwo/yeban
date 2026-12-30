//! T-FIX-2020361：编曲片段修饰键选择、Ctrl+A 全选、右键批量增益/淡入淡出与单步撤销。
//! 真 LivePort 窗口 + 真回调接线；覆盖 down 阶段 drag-grab 重置选区、up 阶段
//! toggle 被拖拽判定吞掉、Ctrl+A 路由与右键成员保持多选。

use std::cell::RefCell;
use std::collections::BTreeSet;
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
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<yeban_app::ui::MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    clips: Vec<EntityId>,
    clip_pool_ids: Vec<EntityId>,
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
    }
    let display_ids = project.display_track_ids();
    let mut clips = Vec::new();
    let mut clip_pool_ids = Vec::new();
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
                    start_tick: slot as u64 * 1920,
                    duration_ticks: 960,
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
            clip_pool_ids.push(clip_id);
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
        UndoSession::open("clip-multiselect", "ui-test", project.clone(), 1).expect("undo"),
    ));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    host::wire_clip_scope(port.ui(), Rc::clone(&live_view), Some(Rc::clone(&undo)));
    host::wire_undo(port.ui(), &undo);
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_clip_fade(port.ui(), &undo);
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
        clip_pool_ids,
    }
}

fn clip_body_id(clip: EntityId) -> String {
    format!("clip-{clip}-body")
}

fn clip_center(port: &mut Port, clip: EntityId) -> LogicalPosition {
    let id = clip_body_id(clip);
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(&id)
        .unwrap_or_else(|| panic!("clip body {id} missing"));
    let b = node.bounds.expect("clip body geometry");
    assert!(
        b.width > 0 && b.height > 0,
        "clip body {id} zero-size: {b:?}"
    );
    LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    )
}

fn click_clip(h: &mut Harness, clip: EntityId, modifier: Option<Key>, button: PointerEventButton) {
    let pos = clip_center(&mut h.port, clip);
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

fn selected_clips(port: &Port) -> Vec<String> {
    port.ui()
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

fn ctrl_a(port: &Port) {
    let handled = port.ui().invoke_key_action(
        "a".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    assert!(handled, "Ctrl+A must be accepted");
    port.window().request_redraw();
}

fn ctrl_z(port: &Port) {
    let handled = port.ui().invoke_key_action(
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
    port.window().request_redraw();
}

fn gain_of(h: &Harness, clip_pool_id: EntityId) -> f32 {
    h.undo
        .with_project(|project| {
            let yeban_model::project::ClipContent::Audio { gain_db, .. } = &project
                .clip_pool
                .get(&clip_pool_id)
                .expect("clip entry")
                .content
            else {
                panic!("audio clip expected");
            };
            *gain_db
        })
        .expect("project")
}

fn fade_in_of(h: &Harness, placement_id: EntityId) -> Option<u64> {
    h.undo
        .with_project(|project| {
            project
                .tracks
                .values()
                .find_map(|track| track.clips.get(&placement_id).map(|p| p.fade_in_ticks))
                .expect("placement")
        })
        .expect("project")
}

#[test]
fn clip_multiselect_modifiers_ctrl_a_batch_gain_fade_single_undo() {
    let mut h = boot();
    // Keep a deterministic mapping clip index -> placement/pool ids.
    let clips = h.clips.clone();
    let pools = h.clip_pool_ids.clone();

    // 1) Plain click selects one clip.
    click_clip(&mut h, clips[0], None, PointerEventButton::Left);
    assert_eq!(
        h.port.ui().get_selected_clip_ulid().as_str(),
        clips[0].to_string()
    );
    assert_eq!(selected_clips(&h.port), vec![clips[0].to_string()]);

    // 2) Shift adds (down drag-grab must not reset selection; up toggle must not be swallowed).
    click_clip(&mut h, clips[1], Some(Key::Shift), PointerEventButton::Left);
    let after_shift = selected_clips(&h.port);
    println!("after shift-click: {after_shift:?}");
    assert_eq!(
        after_shift.len(),
        2,
        "Shift-click must add second clip: {after_shift:?}"
    );
    assert!(
        after_shift.contains(&clips[0].to_string()) && after_shift.contains(&clips[1].to_string())
    );

    // 3) Ctrl/Cmd subtracts.
    click_clip(
        &mut h,
        clips[0],
        Some(Key::Control),
        PointerEventButton::Left,
    );
    let after_ctrl_sub = selected_clips(&h.port);
    println!("after ctrl-click subtract: {after_ctrl_sub:?}");
    assert_eq!(
        after_ctrl_sub,
        vec![clips[1].to_string()],
        "Ctrl-click must remove clip0"
    );

    // 4) Ctrl/Cmd adds back.
    click_clip(
        &mut h,
        clips[0],
        Some(Key::Control),
        PointerEventButton::Left,
    );
    assert_eq!(
        selected_clips(&h.port).len(),
        2,
        "Ctrl-click must add clip0 back"
    );

    // 5) Shift adds third.
    click_clip(&mut h, clips[2], Some(Key::Shift), PointerEventButton::Left);
    let mut three = selected_clips(&h.port);
    three.sort();
    let mut expected_three = vec![
        clips[0].to_string(),
        clips[1].to_string(),
        clips[2].to_string(),
    ];
    expected_three.sort();
    assert_eq!(
        three, expected_three,
        "three clips selected before batch actions"
    );

    // Screenshot evidence: 3 selected clips with visible white selection borders.
    let shot = h.port.window().capture().expect("capture three-selected");
    let shot_path =
        write_artifact("2020361-multiselect-three-selected", &shot).expect("write shot");
    println!("screenshot_three={}", shot_path.display());

    // 6) Right-click on a selected non-primary member keeps the whole selection and opens menu.
    click_clip(&mut h, clips[1], None, PointerEventButton::Right);
    assert_eq!(
        selected_clips(&h.port).len(),
        3,
        "right-click on selected member must preserve multi-selection"
    );
    assert!(
        h.port.ui().get_arrangement_clip_context_open(),
        "right-click must open clip context menu"
    );
    h.port.ui().set_arrangement_clip_context_open(false);

    // 7) Batch gain applies to all 3 selected, unselected stay untouched, one Ctrl+Z restores all.
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[1].to_string().into(), "3.0".into());
    for (ix, pool) in pools.iter().enumerate() {
        let expected = if ix < 3 { 3.0 } else { 0.0 };
        assert_eq!(
            gain_of(&h, *pool),
            expected,
            "clip {ix} gain after batch apply"
        );
    }
    ctrl_z(&h.port);
    for (ix, pool) in pools.iter().enumerate() {
        assert_eq!(
            gain_of(&h, *pool),
            0.0,
            "clip {ix} gain after single undo must restore 0.0"
        );
    }
    // Undo restores document only; selection remains the 3-clip batch target.
    assert_eq!(selected_clips(&h.port).len(), 3, "selection survives undo");

    // 8) Batch fade-in via context command applies to all 3 selected, one Ctrl+Z restores all.
    h.port
        .ui()
        .invoke_command_execute("clip-fade-in-beat".into());
    let mut faded = Vec::new();
    for (ix, placement) in clips.iter().enumerate() {
        let fade = fade_in_of(&h, *placement);
        if ix < 3 {
            assert!(
                fade.unwrap_or(0) > 0,
                "selected clip {ix} must get fade-in: {fade:?}"
            );
            faded.push(fade);
        } else {
            assert_eq!(fade, None, "unselected clip {ix} must stay unfaded");
        }
    }
    assert_eq!(faded[0], faded[1]);
    assert_eq!(faded[1], faded[2]);
    ctrl_z(&h.port);
    for (ix, placement) in clips.iter().enumerate() {
        assert_eq!(
            fade_in_of(&h, *placement),
            None,
            "clip {ix} fade after single undo"
        );
    }

    // 9) Ctrl+A selects all 12 clips in whole project, matching marquee/selection model.
    ctrl_a(&h.port);
    let all = selected_clips(&h.port);
    let expected_all: BTreeSet<String> = clips.iter().map(ToString::to_string).collect();
    let got_all: BTreeSet<String> = all.iter().cloned().collect();
    println!(
        "after Ctrl+A: selected={} primary={}",
        all.len(),
        h.port.ui().get_selected_clip_ulid()
    );
    assert_eq!(
        got_all, expected_all,
        "Ctrl+A must select all 12 project clips"
    );
    assert!(expected_all.contains(h.port.ui().get_selected_clip_ulid().as_str()));
    let shot_all = h.port.window().capture().expect("capture ctrl-a");
    let shot_all_path =
        write_artifact("2020361-ctrl-a-all-selected", &shot_all).expect("write ctrl-a shot");
    println!("screenshot_all={}", shot_all_path.display());

    // 10) Right-click a member of the 12-clip selection -> batch gain hits every clip, one undo.
    click_clip(&mut h, clips[11], None, PointerEventButton::Right);
    assert_eq!(
        selected_clips(&h.port).len(),
        12,
        "right-click after Ctrl+A must preserve all 12 selected"
    );
    h.port.ui().set_arrangement_clip_context_open(false);
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[11].to_string().into(), "-2.0".into());
    for (ix, pool) in pools.iter().enumerate() {
        assert_eq!(
            gain_of(&h, *pool),
            -2.0,
            "clip {ix} gain after Ctrl+A batch apply"
        );
    }
    ctrl_z(&h.port);
    for (ix, pool) in pools.iter().enumerate() {
        assert_eq!(
            gain_of(&h, *pool),
            0.0,
            "clip {ix} gain restored by single undo"
        );
    }
}
