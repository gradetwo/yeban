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

// T-FIX-2020578 (ISS-MYA12AEK-516A20): 增益成功必须覆盖上一条错误 toast，
// 不得让旧的「设置增益失败」与 toast_is_error / pending 跨成功操作残留成假失败。
#[test]
fn gain_success_clears_stale_error_toast_for_batch_ctrl_a_and_single() {
    let mut h = boot();
    let clips = h.clips.clone();
    let pools = h.clip_pool_ids.clone();

    click_clip(&mut h, clips[0], None, PointerEventButton::Left);
    click_clip(&mut h, clips[1], Some(Key::Shift), PointerEventButton::Left);
    click_clip(&mut h, clips[2], Some(Key::Shift), PointerEventButton::Left);
    assert_eq!(selected_clips(&h.port).len(), 3);

    // 1) 非法输入留下错误 toast + 底栏错误回执。
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[1].to_string().into(), "abc".into());
    assert!(
        h.port.ui().get_toast_is_error(),
        "invalid gain must be an error"
    );
    assert!(h.port.ui().get_toast_message().contains("设置增益失败"));
    assert!(
        h.port
            .ui()
            .get_module_status_text()
            .contains("设置增益失败")
    );

    // 错误期间被挡下的 info 进入 pending；随后成功的批量增益必须收口。
    let _ = yeban_app::toast::notify(h.port.ui(), "被挡下的旧提示", false);
    assert_eq!(
        h.port.ui().get_toast_pending_info().as_str(),
        "被挡下的旧提示"
    );

    // 2) 3 选批量增益成功：文案点名个数与设值，清 error + pending。
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[1].to_string().into(), "3.0".into());
    let ui = h.port.ui();
    assert!(
        !ui.get_toast_is_error(),
        "success must clear stale error flag"
    );
    assert!(ui.get_toast_message().contains("3 个选中片段"));
    assert!(ui.get_toast_message().contains("+3.00 dB"));
    assert!(
        ui.get_toast_pending_info().is_empty(),
        "stale pending info must be cleared"
    );
    assert!(!ui.get_module_status_text().contains("设置增益失败"));
    assert!(ui.get_module_status_text().contains("+3.00 dB"));
    for (ix, pool) in pools.iter().enumerate().take(3) {
        assert_eq!(gain_of(&h, *pool), 3.0, "selected clip {ix} gain");
    }
    for (ix, pool) in pools.iter().enumerate().skip(3) {
        assert_eq!(gain_of(&h, *pool), 0.0, "unselected clip {ix} unchanged");
    }

    // 3) 再次错误后 Ctrl+A 全选批量 "-2.0" 成功，同样清旧错误。
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[1].to_string().into(), "abc".into());
    assert!(h.port.ui().get_toast_is_error());
    ctrl_a(&h.port);
    assert_eq!(selected_clips(&h.port).len(), 12);
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[11].to_string().into(), "-2.0".into());
    let ui = h.port.ui();
    assert!(
        !ui.get_toast_is_error(),
        "Ctrl+A success must clear stale error flag"
    );
    assert!(ui.get_toast_message().contains("12 个选中片段"));
    assert!(ui.get_toast_message().contains("-2.00 dB"));
    assert!(ui.get_toast_pending_info().is_empty());
    for (ix, pool) in pools.iter().enumerate() {
        assert_eq!(gain_of(&h, *pool), -2.0, "all-selected clip {ix} gain");
    }

    // 4) 错误后对非选区单片段（clips[8]）应用增益成功：只改该片段并清旧错误。
    click_clip(&mut h, clips[0], None, PointerEventButton::Left);
    assert_eq!(selected_clips(&h.port), vec![clips[0].to_string()]);
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[0].to_string().into(), "abc".into());
    assert!(h.port.ui().get_toast_is_error());
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[8].to_string().into(), "1.25".into());
    let ui = h.port.ui();
    assert!(!ui.get_toast_is_error());
    assert!(ui.get_toast_message().contains("片段增益已设为 +1.25 dB"));
    assert!(ui.get_toast_pending_info().is_empty());
    assert_eq!(gain_of(&h, pools[8]), 1.25);
    assert_eq!(gain_of(&h, pools[0]), -2.0, "non-member clip0 untouched");
    // 直接以 non-member clip_ulid 触发增益不改 UI 选区（本地按主片段单改）。
    assert_eq!(selected_clips(&h.port), vec![clips[0].to_string()]);

    // 5) 错误后同值成功的「增益未变」也必须清旧错误。
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[8].to_string().into(), "abc".into());
    assert!(h.port.ui().get_toast_is_error());
    h.port
        .ui()
        .invoke_clip_gain_apply(clips[8].to_string().into(), "1.25".into());
    let ui = h.port.ui();
    assert!(!ui.get_toast_is_error());
    assert!(ui.get_toast_message().contains("片段增益未变"));
    assert!(ui.get_toast_pending_info().is_empty());
}

// T-FIX-2020578 P2-③：GUI gain 超范围拒绝必须点名合法范围（-96..=+24 dB），
// 且整批原子不改工程；边界值本身可接受。
#[test]
fn gain_out_of_range_rejects_with_legal_range_and_no_mutation() {
    let mut h = boot();
    let clips = h.clips.clone();
    let pools = h.clip_pool_ids.clone();
    click_clip(&mut h, clips[0], None, PointerEventButton::Left);
    click_clip(&mut h, clips[1], Some(Key::Shift), PointerEventButton::Left);
    click_clip(&mut h, clips[2], Some(Key::Shift), PointerEventButton::Left);
    assert_eq!(selected_clips(&h.port).len(), 3);

    for raw in ["999", "-999"] {
        h.port
            .ui()
            .invoke_clip_gain_apply(clips[1].to_string().into(), raw.into());
        let ui = h.port.ui();
        let message = ui.get_toast_message().to_string();
        assert!(ui.get_toast_is_error(), "{raw}: must be an error toast");
        assert!(message.contains("设置增益失败"), "{raw}: {message}");
        assert!(message.contains("超出合法范围"), "{raw}: {message}");
        assert!(message.contains("-96.00"), "{raw}: {message}");
        assert!(message.contains("+24.00 dB"), "{raw}: {message}");
        assert!(
            !message.contains("片段身份已变化或模型拒收"),
            "{raw}: must not fall through to generic model rejection: {message}"
        );
        for (ix, pool) in pools.iter().enumerate() {
            assert_eq!(
                gain_of(&h, *pool),
                0.0,
                "{raw}: clip {ix} must stay unchanged"
            );
        }
    }

    // Inclusive bounds still apply normally.
    for raw in ["24", "-96"] {
        let expected: f32 = raw.parse().expect("bound");
        h.port
            .ui()
            .invoke_clip_gain_apply(clips[1].to_string().into(), raw.into());
        assert!(
            !h.port.ui().get_toast_is_error(),
            "{raw}: boundary accepted"
        );
        for (ix, pool) in pools.iter().enumerate().take(3) {
            assert_eq!(gain_of(&h, *pool), expected, "{raw}: clip {ix}");
        }
    }
}

// T-FIX-2020784：修饰键点击的选区切换必须延迟到左键释放（pointer-up）再提交，
// 禁止在 pointer-down 内同步回调宿主改动选区块模型（真实事件循环下会回调重入挂死）。
// 同时覆盖无选区时 Shift/Ctrl 点击的明确行为：Shift 点击选中该片段，Ctrl 点击再减选为空。
#[test]
fn modifier_click_defers_selection_toggle_until_pointer_up() {
    let mut h = boot();
    let clips = h.clips.clone();

    // 1) 普通点击选中 clips[0]。
    click_clip(&mut h, clips[0], None, PointerEventButton::Left);
    assert_eq!(selected_clips(&h.port), vec![clips[0].to_string()]);

    // 2) Shift 按下阶段只记录意图，不得立刻改选区；释放后才加选。
    let pos = clip_center(&mut h.port, clips[1]);
    h.port.window().key_press(Key::Shift);
    h.port.window().pointer_down(pos, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after shift down");
    assert_eq!(
        selected_clips(&h.port),
        vec![clips[0].to_string()],
        "Shift pointer-down must not synchronously toggle selection (reentrant callback freeze)"
    );
    h.port.window().pointer_up(pos, PointerEventButton::Left);
    h.port.window().key_release(Key::Shift);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after shift up");
    let after_shift = selected_clips(&h.port);
    assert_eq!(
        after_shift.len(),
        2,
        "Shift click must add after release: {after_shift:?}"
    );
    assert!(after_shift.contains(&clips[0].to_string()));
    assert!(after_shift.contains(&clips[1].to_string()));

    // 3) Ctrl 按下阶段同样不改选区；释放后减选 clips[0]。
    let pos0 = clip_center(&mut h.port, clips[0]);
    h.port.window().key_press(Key::Control);
    h.port.window().pointer_down(pos0, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after ctrl down");
    assert_eq!(
        selected_clips(&h.port).len(),
        2,
        "Ctrl pointer-down must not synchronously toggle selection"
    );
    h.port.window().pointer_up(pos0, PointerEventButton::Left);
    h.port.window().key_release(Key::Control);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after ctrl up");
    assert_eq!(selected_clips(&h.port), vec![clips[1].to_string()]);

    // 4) 清空选区：Ctrl 再点剩余唯一片段 clips[1] 减选为空。
    let pos1 = clip_center(&mut h.port, clips[1]);
    h.port.window().key_press(Key::Control);
    h.port.window().pointer_down(pos1, PointerEventButton::Left);
    h.port.window().pointer_up(pos1, PointerEventButton::Left);
    h.port.window().key_release(Key::Control);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree clear to empty");
    assert!(
        selected_clips(&h.port).is_empty(),
        "Ctrl click sole clip must clear selection"
    );

    // 5) 无选区时 Shift 点击：down 不动，up 只选中被点片；Ctrl 再点同一片减选为空。
    let p2 = clip_center(&mut h.port, clips[2]);
    h.port.window().key_press(Key::Shift);
    h.port.window().pointer_down(p2, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree empty shift down");
    assert!(
        selected_clips(&h.port).is_empty(),
        "empty selection must stay empty on down"
    );
    h.port.window().pointer_up(p2, PointerEventButton::Left);
    h.port.window().key_release(Key::Shift);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree empty shift up");
    assert_eq!(selected_clips(&h.port), vec![clips[2].to_string()]);

    h.port.window().key_press(Key::Control);
    h.port.window().pointer_down(p2, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree sole ctrl down");
    assert_eq!(selected_clips(&h.port), vec![clips[2].to_string()]);
    h.port.window().pointer_up(p2, PointerEventButton::Left);
    h.port.window().key_release(Key::Control);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree sole ctrl up");
    assert!(
        selected_clips(&h.port).is_empty(),
        "Ctrl click sole selected clip must deselect to empty after release"
    );
}
