//! T-FIX-2020932 (ISS-MYB86BWB-625C2F, ISS-MYB865EL-8EBDF8):
//! a clip that is already selected must still win pointer-down over the
//! vertical playhead hot strip that sits at the click point after
//! selection. Regression: the root full-height playhead TouchArea covered
//! clips; after clicking a clip the playhead moved under the pointer, so
//! the second gesture hit the playhead and scrubbed instead of moving the
//! clip (selected single clip, secondary member of a multi-selection, and
//! frozen mixed selection all silently no-op'ed without disclosure).

use std::cell::RefCell;
use std::rc::Rc;
use std::str::FromStr as _;
use std::time::Duration;

use slint::platform::{Key, PointerEventButton};
use slint::{ComponentHandle as _, LogicalPosition, Model as _};
use yeban_app::bridge::{TrackHeightLayout, ViewState};
use yeban_app::cli::Language;
use yeban_app::dirty_guard;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, LoopConfig};
use yeban_model::samples::demo_project;
use yeban_model::{EntityId, TrackKind};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

type Port = LivePort<yeban_app::ui::MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    placements: Vec<EntityId>,
}

fn ulid(n: u64) -> EntityId {
    EntityId::from_str(&format!("01MD{n:022}")).expect("ULID")
}

fn boot(lang: Language, frozen_second: bool) -> Harness {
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
    assert!(display_ids.len() >= 2, "demo project must have two tracks");
    let mut placements = Vec::new();
    for (slot, track_id) in display_ids.iter().take(2).enumerate() {
        let track = project.tracks.get_mut(track_id).expect("track");
        track.kind = TrackKind::Audio;
        track.name = match (slot, frozen_second) {
            (0, _) => "MelodyTrack".to_owned(),
            (_, true) => "FrozenTrack".to_owned(),
            (_, false) => "CounterTrack".to_owned(),
        };
        if slot == 1 && frozen_second {
            track.frozen = Some(true);
        }
        let clip_id = ulid(3000 + slot as u64);
        let placement_id = ulid(2000 + slot as u64);
        let mut entry = audio_template.clone();
        entry.id = clip_id;
        entry.name = format!("Clip{slot}");
        if let ClipContent::Audio { gain_db, .. } = &mut entry.content {
            *gain_db = 0.0;
        }
        project.clip_pool.insert(clip_id, entry);
        let duration_ticks = 960;
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        placements.push(placement_id);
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
    assert!(
        host::apply_language(port.ui(), lang),
        "apply_language({lang:?})"
    );
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("selected-clip-drag", "ui-test", project.clone(), 1).expect("undo"),
    ));
    let saved = Rc::new(dirty_guard::SavedHead::new());
    saved.mark_saved(undo.display().head);
    dirty_guard::install(saved);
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
    // Mirror the production `wire_ruler_seek` UI effect without a live
    // engine ring: every ruler-seek callback moves the playhead to the
    // clicked timeline x, which is exactly how clicking a clip moves the
    // playhead under the pointer before the next drag.
    let weak = port.ui().as_weak();
    port.ui().on_ruler_seek(move |x| {
        if let Some(ui) = weak.upgrade() {
            let tpp = ui.get_roll_ticks_per_pixel().max(1);
            let tick = (x * tpp as f32).round().max(0.0) as i32;
            ui.set_playhead_ticks(tick);
        }
    });
    port.ui().invoke_focus_shortcut_layer();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");
    Harness {
        port,
        undo,
        placements,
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

fn click_clip(h: &mut Harness, clip: EntityId, modifier: Option<Key>) {
    let pos = clip_center(&mut h.port, clip);
    if let Some(key) = modifier {
        h.port.window().key_press(key);
    }
    h.port.window().pointer_down(pos, PointerEventButton::Left);
    h.port.window().pointer_up(pos, PointerEventButton::Left);
    if let Some(key) = modifier {
        h.port.window().key_release(key);
    }
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after click");
}

fn drag_clip(h: &mut Harness, clip: EntityId, dx: f32) {
    let from = clip_center(&mut h.port, clip);
    let to = LogicalPosition::new(from.x + dx, from.y);
    h.port.window().request_redraw();
    h.port.window().pointer_down(from, PointerEventButton::Left);
    let steps = 12usize;
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        h.port
            .window()
            .pointer_move(LogicalPosition::new(from.x + dx * t, from.y));
    }
    h.port.window().pointer_up(to, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after drag");
    // Let the zero-delay reproject timer run before reading UI save status.
    std::thread::sleep(Duration::from_millis(20));
    slint::platform::update_timers_and_animations();
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after reproject");
}

fn selected_clips(port: &Port) -> Vec<String> {
    port.ui()
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

fn start_tick(h: &Harness, placement: EntityId) -> u64 {
    h.undo
        .with_project(|project| {
            project
                .tracks
                .values()
                .find_map(|track| track.clips.get(&placement).map(|p| p.start_tick))
                .expect("placement exists")
        })
        .expect("project")
}

fn ctrl_z(port: &Port) -> bool {
    port.ui().invoke_focus_shortcut_layer();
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
    port.window().request_redraw();
    let _ = handled;
    handled
}

fn ctrl_a(port: &Port) {
    port.ui().invoke_focus_shortcut_layer();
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

fn ctrl_shift_z(port: &Port) -> bool {
    port.ui().invoke_focus_shortcut_layer();
    let handled = port.ui().invoke_key_action(
        if cfg!(target_os = "macos") {
            "z"
        } else {
            "\u{1a}"
        }
        .into(),
        true,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    port.window().request_redraw();
    handled
}

fn maybe_capture(port: &mut Port, name: &str) {
    let Ok(dir) = std::env::var("YEBAN_T2020932_SCREENSHOT_DIR") else {
        return;
    };
    if dir.trim().is_empty() {
        return;
    }
    std::fs::create_dir_all(&dir).expect("screenshot dir");
    let png = port.capture_png().expect("capture UI screenshot");
    let path = std::path::Path::new(&dir).join(name);
    std::fs::write(&path, png).expect("write screenshot");
    println!("screenshot={}", path.display());
}

fn assert_dirty_status(h: &Harness) {
    let display = h.undo.display();
    assert!(
        display.head.is_some() && dirty_guard::current_is_dirty(display.head),
        "after drag the project head must be dirty relative to the saved baseline: head={:?}, saved={:?}",
        display.head,
        dirty_guard::saved_head()
    );
    assert_eq!(display.undone, 0, "successful drag leaves redo empty");
}

#[test]
fn single_selected_clip_drag_moves_clip_without_scrubbing_playhead() {
    let mut h = boot(Language::ZhCn, false);
    let clip = h.placements[0];
    click_clip(&mut h, clip, None);
    assert_eq!(selected_clips(&h.port), vec![clip.to_string()]);
    let click_tick = h.port.ui().get_playhead_ticks();
    assert!(
        click_tick > 0,
        "clicking the clip must move playhead onto it"
    );
    let commits_before = h.undo.display().commit_count;

    drag_clip(&mut h, clip, 120.0);

    let moved = start_tick(&h, clip);
    assert!(moved > 0, "selected clip must move; start_tick={moved}");
    assert_eq!(
        h.port.ui().get_playhead_ticks(),
        click_tick,
        "dragging a selected clip must not scrub the playhead"
    );
    assert_eq!(selected_clips(&h.port), vec![clip.to_string()]);
    assert_eq!(
        h.undo.display().commit_count,
        commits_before + 1,
        "one drag = one undo commit"
    );
    assert_dirty_status(&h);
    maybe_capture(&mut h.port, "t2020932-single-selected-drag-fixed.png");

    assert!(ctrl_z(&h.port), "Ctrl+Z must undo the drag");
    std::thread::sleep(Duration::from_millis(20));
    slint::platform::update_timers_and_animations();
    let _ = h.port.refresh_tree(None);
    assert_eq!(start_tick(&h, clip), 0, "single undo restores start_tick");
    assert_eq!(
        selected_clips(&h.port),
        vec![clip.to_string()],
        "selection stays on the moved clip after undo"
    );
    assert!(ctrl_shift_z(&h.port), "Ctrl+Shift+Z must redo the drag");
    std::thread::sleep(Duration::from_millis(20));
    slint::platform::update_timers_and_animations();
    let _ = h.port.refresh_tree(None);
    assert_eq!(
        start_tick(&h, clip),
        moved,
        "redo restores moved start_tick"
    );
}

#[test]
fn multi_select_drag_from_any_selected_clip_moves_group_without_scrubbing_playhead() {
    let mut h = boot(Language::ZhCn, false);
    let first = h.placements[0];
    let second = h.placements[1];
    click_clip(&mut h, first, None);
    ctrl_a(&h.port);
    let mut selected = selected_clips(&h.port);
    selected.sort();
    let mut expected = vec![first.to_string(), second.to_string()];
    expected.sort();
    assert_eq!(selected, expected, "Ctrl+A selects first + second");
    let primary = EntityId::from_str(&h.port.ui().get_selected_clip_ulid()).expect("primary ulid");
    assert!(
        primary == first || primary == second,
        "primary must be one of the selected clips"
    );
    let secondary = if primary == first { second } else { first };
    let click_tick = h.port.ui().get_playhead_ticks();
    assert!(click_tick > 0, "selection click moves playhead under click");

    // Both clips share the click x, so the vertical playhead strip sits on
    // top of both members before the fix; either member must still drag.
    for (label, member, other) in [
        ("secondary", secondary, primary),
        ("primary", primary, secondary),
    ] {
        let commits_before = h.undo.display().commit_count;
        let before_member = start_tick(&h, member);
        let before_other = start_tick(&h, other);
        drag_clip(&mut h, member, 120.0);
        let delta_member = start_tick(&h, member) - before_member;
        let delta_other = start_tick(&h, other) - before_other;
        assert!(
            delta_member > 0 && delta_member == delta_other,
            "drag from {label} member must move whole group by the same delta: member={delta_member}, other={delta_other}"
        );
        assert_eq!(
            h.port.ui().get_playhead_ticks(),
            click_tick,
            "dragging selected {label} member must not scrub the playhead"
        );
        let mut after = selected_clips(&h.port);
        after.sort();
        assert_eq!(
            after, expected,
            "multi-selection preserved after {label} drag"
        );
        assert_eq!(
            h.port.ui().get_selected_clip_ulid().as_str(),
            primary.to_string(),
            "primary stays stable after {label} drag"
        );
        assert_eq!(
            h.undo.display().commit_count,
            commits_before + 1,
            "{label} group drag = one undo commit"
        );
        assert_dirty_status(&h);
        if label == "secondary" {
            maybe_capture(&mut h.port, "t2020932-multiselect-secondary-drag-fixed.png");
            assert!(ctrl_z(&h.port), "Ctrl+Z must undo the group drag");
            std::thread::sleep(Duration::from_millis(20));
            slint::platform::update_timers_and_animations();
            let _ = h.port.refresh_tree(None);
            assert_eq!(
                start_tick(&h, member),
                before_member,
                "undo restores member"
            );
            assert_eq!(start_tick(&h, other), before_other, "undo restores other");
            let mut after_undo = selected_clips(&h.port);
            after_undo.sort();
            assert_eq!(after_undo, expected, "selection preserved after group undo");
            assert_eq!(
                h.port.ui().get_playhead_ticks(),
                click_tick,
                "undo must not scrub the playhead"
            );
        }
    }
}

#[test]
fn frozen_mixed_selection_drag_from_any_member_reports_rejection_in_both_locales() {
    let mut h = boot(Language::ZhCn, true);
    let normal = h.placements[0];
    let frozen = h.placements[1];
    click_clip(&mut h, normal, None);
    ctrl_a(&h.port);
    assert_eq!(selected_clips(&h.port).len(), 2, "mixed selection ready");
    let click_tick = h.port.ui().get_playhead_ticks();
    assert!(click_tick > 0, "selection click moved playhead under clips");
    let commits_before = h.undo.display().commit_count;

    // Both the secondary (frozen) member and the primary (normal) member
    // must enter the clip-drag path and surface the frozen-track disclosure.
    for lang in [Language::ZhCn, Language::EnUs] {
        assert!(
            host::apply_language(h.port.ui(), lang),
            "apply_language({lang:?})"
        );
        h.port.window().request_redraw();
        let _ = h.port.refresh_tree(None).expect("tree after locale switch");
        for (label, member) in [("frozen-member", frozen), ("normal-member", normal)] {
            h.port.ui().set_module_status_text("".into());
            drag_clip(&mut h, member, 120.0);
            assert_eq!(start_tick(&h, normal), 0, "{label}: normal clip stays put");
            assert_eq!(start_tick(&h, frozen), 0, "{label}: frozen clip stays put");
            assert_eq!(
                h.port.ui().get_playhead_ticks(),
                click_tick,
                "{label}: frozen rejection must not scrub the playhead"
            );
            let display = h.undo.display();
            assert_eq!(
                display.commit_count, commits_before,
                "{label}: rejected drag must not commit"
            );
            assert!(
                !dirty_guard::current_is_dirty(display.head),
                "{label}: rejected drag must not dirty the project"
            );
            let receipt = h.port.ui().get_module_status_text().to_string();
            assert!(
                receipt.contains("FrozenTrack"),
                "{label} lang={lang:?}: visible receipt must name frozen track: {receipt:?}"
            );
            let expected_word = match lang {
                Language::EnUs => "frozen",
                _ => "冻结",
            };
            let normalized = receipt.to_lowercase();
            assert!(
                normalized.contains(expected_word.to_lowercase().as_str()),
                "{label} lang={lang:?}: receipt must disclose frozen refusal: {receipt:?}"
            );
            assert!(
                !h.port.ui().get_module_status_succeeded(),
                "{label}: frozen refusal is not a success"
            );
        }
        if matches!(lang, Language::ZhCn) {
            maybe_capture(&mut h.port, "t2020932-frozen-rejection-zh.png");
        }
    }
}

#[test]
fn ruler_scrub_still_works_when_no_clip_is_under_pointer() {
    let mut h = boot(Language::ZhCn, false);
    let tree = h.port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id("arrangement-ruler")
        .expect("arrangement ruler");
    let bounds = node.bounds.expect("ruler geometry");
    assert!(
        bounds.width > 0 && bounds.height > 0,
        "ruler geometry: {bounds:?}"
    );
    // Local x=500px is inside the demo loop range and clear of the loop
    // end grip at ~820px, so pointer-down lands on the ruler TouchArea.
    let cx = 500.0_f64;
    let cy = f64::from(bounds.height) / 2.0;
    h.port
        .dispatch_pointer_down("arrangement-ruler", cx, cy, PointerButton::Left)
        .expect("press ruler");
    h.port
        .dispatch_pointer_up(PointerButton::Left)
        .expect("release ruler");
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None);
    assert!(
        h.port.ui().get_playhead_ticks() > 0,
        "ruler click must still scrub the playhead"
    );
    assert!(
        start_tick(&h, h.placements[0]) == 0,
        "scrub does not move clip"
    );
}
