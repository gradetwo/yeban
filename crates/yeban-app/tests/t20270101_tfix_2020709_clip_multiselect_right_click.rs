//! T-FIX-2020709：编排多选状态下右键任一已选片段必须保留整组选择，
//! 菜单批量 fade/gain 作用于全选集并在文案披露数量；右键未选片段才切回单选。
//! 先写红对照：基线在双选右键首/尾塌缩选区的场景必须红。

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
use yeban_ui_test_port::render::LivePort;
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
    host::apply_language(port.ui(), yeban_app::cli::Language::ZhCn);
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

fn clip_center(port: &mut Port, clip: EntityId) -> LogicalPosition {
    let id = format!("clip-{clip}-body");
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(&id)
        .unwrap_or_else(|| panic!("clip body {id} missing"));
    let b = node.bounds.expect("clip body geometry");
    assert!(b.width > 0 && b.height > 0, "clip body {id} zero-size");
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

fn selected_set(port: &Port) -> BTreeSet<String> {
    selected_clips(port).into_iter().collect()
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

fn close_menu(port: &Port) {
    port.ui().set_arrangement_clip_context_open(false);
    port.window().request_redraw();
}

#[test]
fn right_click_selected_clip_keeps_selection_and_batch_fade_gain_disclose_count() {
    let mut h = boot();
    let clips = h.clips.clone();
    let pools = h.clip_pool_ids.clone();
    // A=track0 slot0（顶部），C=track1 slot0（下方）；三选再加 B=track0 slot1。
    let a = clips[0];
    let b = clips[1];
    let c = clips[4];

    // 1) 多种双选组合（同轨/跨轨、Ctrl/Shift、两成员正反序）：右键任一已选成员都不得塌缩。
    for (tag, first, second, modifier) in [
        ("same-track-gap/ctrl", a, clips[2], Some(Key::Control)),
        ("cross-track-lower-first/ctrl", c, a, Some(Key::Control)),
        ("cross-track-upper-first/ctrl", a, c, Some(Key::Control)),
        ("cross-track-lower-first/shift", c, a, Some(Key::Shift)),
        ("same-track-gap/shift", a, clips[2], Some(Key::Shift)),
    ] {
        click_clip(&mut h, first, None, PointerEventButton::Left);
        click_clip(&mut h, second, modifier, PointerEventButton::Left);
        assert_eq!(selected_clips(&h.port).len(), 2, "{tag}: double selection");
        click_clip(&mut h, first, None, PointerEventButton::Right);
        let got = selected_set(&h.port);
        assert_eq!(
            got,
            [first.to_string(), second.to_string()]
                .into_iter()
                .collect(),
            "{tag}: right-click first must keep both, got {got:?}"
        );
        close_menu(&h.port);
        click_clip(&mut h, second, None, PointerEventButton::Right);
        let got = selected_set(&h.port);
        assert_eq!(
            got,
            [first.to_string(), second.to_string()]
                .into_iter()
                .collect(),
            "{tag}: right-click second must keep both, got {got:?}"
        );
        close_menu(&h.port);
    }

    // 1b) A + C 双选（Ctrl 加选），右键 A（首个成员）→ 必须保持双选、菜单打开。
    click_clip(&mut h, a, None, PointerEventButton::Left);
    click_clip(&mut h, c, Some(Key::Control), PointerEventButton::Left);
    assert_eq!(selected_clips(&h.port).len(), 2, "A+C double selection");
    click_clip(&mut h, a, None, PointerEventButton::Right);
    let after_right_a = selected_set(&h.port);
    assert_eq!(
        after_right_a,
        [a.to_string(), c.to_string()].into_iter().collect(),
        "right-click A must keep A+C selection, got {after_right_a:?}"
    );
    assert!(h.port.ui().get_arrangement_clip_context_open());
    let tree = h.port.refresh_tree(None).expect("menu tree");
    let menu_label = &tree
        .find_by_id("arrangement-clip-context-fade-in-beat")
        .expect("batch fade menu item")
        .label;
    assert!(
        menu_label.contains("2 个选中片段"),
        "multi-select clip menu must disclose batch target count, got: {menu_label}"
    );
    close_menu(&h.port);

    // 2) 右键 C（尾成员）→ 同样保持双选。
    click_clip(&mut h, c, None, PointerEventButton::Right);
    let after_right_c = selected_set(&h.port);
    assert_eq!(
        after_right_c,
        [a.to_string(), c.to_string()].into_iter().collect(),
        "right-click C must keep A+C selection, got {after_right_c:?}"
    );
    close_menu(&h.port);

    // 3) 双选右键 A 后批量 fade：两个成员都生效，toast 披露 2 个选中片段。
    click_clip(&mut h, a, None, PointerEventButton::Right);
    assert_eq!(
        selected_clips(&h.port).len(),
        2,
        "right-click A keeps A+C before fade"
    );
    close_menu(&h.port);
    h.port
        .ui()
        .invoke_command_execute("clip-fade-in-beat".into());
    for (name, placement) in [("A", a), ("C", c)] {
        assert!(
            fade_in_of(&h, placement).unwrap_or(0) > 0,
            "batch fade after right-click A must hit {name}"
        );
    }
    let toast = h.port.ui().get_toast_message().to_string();
    assert!(
        toast.contains("2 个选中片段"),
        "batch fade toast must disclose selected count, got: {toast}"
    );

    // 4) 双选右键 A 后批量 gain：两个成员都生效，toast 披露 2 个选中片段。
    click_clip(&mut h, a, None, PointerEventButton::Right);
    assert_eq!(
        selected_clips(&h.port).len(),
        2,
        "right-click A keeps A+C before gain"
    );
    close_menu(&h.port);
    h.port
        .ui()
        .invoke_clip_gain_apply(a.to_string().into(), "3.0".into());
    assert_eq!(gain_of(&h, pools[0]), 3.0, "batch gain must hit A");
    assert_eq!(gain_of(&h, pools[4]), 3.0, "batch gain must hit C");
    let toast = h.port.ui().get_toast_message().to_string();
    assert!(
        toast.contains("2 个选中片段"),
        "batch gain toast must disclose selected count, got: {toast}"
    );
    assert_eq!(
        selected_clips(&h.port).len(),
        2,
        "batch gain keeps A+C selection"
    );

    // 5) 三选 A+B+C 右键 A → 保持三选。
    click_clip(&mut h, clips[2], None, PointerEventButton::Left);
    click_clip(&mut h, a, None, PointerEventButton::Left);
    click_clip(&mut h, b, Some(Key::Shift), PointerEventButton::Left);
    click_clip(&mut h, c, Some(Key::Shift), PointerEventButton::Left);
    assert_eq!(selected_clips(&h.port).len(), 3, "A+B+C triple selection");
    click_clip(&mut h, a, None, PointerEventButton::Right);
    let after_right_triple = selected_set(&h.port);
    assert_eq!(
        after_right_triple,
        [a.to_string(), b.to_string(), c.to_string()]
            .into_iter()
            .collect(),
        "right-click A in triple selection must keep all three, got {after_right_triple:?}"
    );
    close_menu(&h.port);

    // 6) 右键未选片段（clips[5]）→ 才切换为单选该片段。
    let unselected = clips[5];
    click_clip(&mut h, unselected, None, PointerEventButton::Right);
    assert_eq!(
        selected_clips(&h.port),
        vec![unselected.to_string()],
        "right-click unselected clip must collapse to that single clip"
    );
    assert!(h.port.ui().get_arrangement_clip_context_open());
    let tree = h.port.refresh_tree(None).expect("single menu tree");
    let menu_label = &tree
        .find_by_id("arrangement-clip-context-fade-in-beat")
        .expect("single fade menu item")
        .label;
    assert!(
        !menu_label.contains("个选中片段"),
        "single-select clip menu must not show batch count suffix, got: {menu_label}"
    );
    close_menu(&h.port);
}
