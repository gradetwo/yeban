//! T-FIX-2020925：冻结轨片段拖动不得静默；拖动一开始就响亮拒绝且不显示伪预览；
//! 未冻结轨正常拖动不能回退。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::str::FromStr as _;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::{DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState};
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, LoopConfig};
use yeban_model::samples::demo_project;
use yeban_model::{EntityId, TrackKind};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, encode_rgb8};

type Port = LivePort<yeban_app::ui::MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    frozen_clip: EntityId,
    free_clip: EntityId,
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
    let frozen_clip = ulid(3101);
    let free_clip = ulid(3102);
    for (slot, track_id) in display_ids.iter().take(2).enumerate() {
        let track = project.tracks.get_mut(track_id).expect("track");
        track.kind = TrackKind::Audio;
        track.name = if slot == 0 {
            "冻结鼓轨"
        } else {
            "自由鼓轨"
        }
        .to_string();
        track.frozen = Some(slot == 0);
        let clip_pool_id = ulid(4101 + slot as u64);
        let placement_id = if slot == 0 { frozen_clip } else { free_clip };
        let mut entry = audio_template.clone();
        entry.id = clip_pool_id;
        entry.name = format!("Target {slot}");
        if let ClipContent::Audio { gain_db, .. } = &mut entry.content {
            *gain_db = 0.0;
        }
        project.clip_pool.insert(clip_pool_id, entry);
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id: clip_pool_id,
                start_tick: 1920,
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
    }
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        None,
        &HashSet::new(),
    )
    .expect("project view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("main window");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    host::apply_language(port.ui(), Language::ZhCn);
    port.ui().set_show_lower_dock(false);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("tfix-2020925-frozen-drag", "ui-test", project.clone(), 1)
            .expect("undo session"),
    ));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    host::wire_clip_scope(port.ui(), Rc::clone(&live_view), Some(Rc::clone(&undo)));
    host::wire_undo(port.ui(), &undo);
    host::wire_edit_surfaces(port.ui(), &undo);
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
    let _ = port.window().capture().expect("warm capture");
    Harness {
        port,
        undo,
        frozen_clip,
        free_clip,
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

fn drag_clip(h: &mut Harness, clip: EntityId, dx: f32, release: bool) {
    let start = clip_center(&mut h.port, clip);
    h.port
        .window()
        .pointer_down(start, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after down");
    for step in [10.0_f32, 40.0, dx] {
        h.port
            .window()
            .pointer_move(LogicalPosition::new(start.x + step, start.y));
        h.port.window().request_redraw();
        let _ = h.port.refresh_tree(None).expect("tree after move");
    }
    if release {
        h.port.window().pointer_up(
            LogicalPosition::new(start.x + dx, start.y),
            PointerEventButton::Left,
        );
        h.port.window().request_redraw();
        let _ = h.port.refresh_tree(None).expect("tree after up");
        yeban_app::ui_scheduler::pump();
    }
}

fn clip_start_tick(h: &Harness, placement: EntityId) -> u64 {
    h.undo
        .with_project(|project| {
            project
                .tracks
                .values()
                .flat_map(|track| track.clips.values())
                .find(|clip| clip.id == placement)
                .map(|clip| clip.start_tick)
        })
        .flatten()
        .expect("placement must exist")
}

fn save_shot(h: &mut Harness, name: &str) {
    if let Ok(img) = h.port.window().capture() {
        let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/ui-test-port")
            .join(format!("{name}.png"));
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(out, encode_rgb8(&img));
    }
}

#[test]
fn frozen_clip_drag_is_rejected_loudly_without_preview() {
    let mut h = boot();
    let clip = h.frozen_clip;
    let before = clip_start_tick(&h, clip);
    drag_clip(&mut h, clip, 80.0, false);

    let ui = h.port.ui();
    let status = ui.get_module_status_text().to_string();
    println!(
        "[2020925] after frozen move: status={status:?} succeeded={} drag_ulid={:?} preview_dx={}",
        ui.get_module_status_succeeded(),
        ui.get_clip_drag_ulid(),
        ui.get_clip_drag_preview_dx()
    );
    assert!(
        status.contains("冻结鼓轨") && status.contains("已冻结"),
        "冻结轨拖动必须在移动阶段就点名轨道并响亮拒绝，实际回执：{status:?}"
    );
    assert!(
        !ui.get_module_status_succeeded(),
        "冻结拒绝回执必须是失败态"
    );
    assert!(
        ui.get_clip_drag_ulid().is_empty(),
        "冻结轨不得保留伪拖拽态：{:?}",
        ui.get_clip_drag_ulid()
    );
    assert_eq!(
        ui.get_clip_drag_preview_dx(),
        0.0,
        "冻结轨拖动不得显示位移预览"
    );
    assert_eq!(clip_start_tick(&h, clip), before, "冻结轨片段必须保持原位");

    h.port
        .window()
        .pointer_up(LogicalPosition::new(0.0, 0.0), PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after release");
    save_shot(&mut h, "01_frozen_clip_drag_rejected");
    let ui = h.port.ui();
    let receipt = ui.get_module_status_text().to_string();
    assert!(
        receipt.contains("冻结鼓轨") && receipt.contains("已冻结"),
        "松手后拒绝回执不得被静默清掉：{receipt:?}"
    );
    assert_eq!(
        clip_start_tick(&h, clip),
        before,
        "松手后冻结轨片段仍保持原位"
    );
}

#[test]
fn unfrozen_clip_drag_still_moves_clip_normally() {
    let mut h = boot();
    let clip = h.free_clip;
    let before = clip_start_tick(&h, clip);
    drag_clip(&mut h, clip, 80.0, true);
    let after = clip_start_tick(&h, clip);
    let ui = h.port.ui();
    let status = ui.get_module_status_text().to_string();
    println!("[2020925] unfrozen drag: before={before} after={after} status={status:?}");
    assert!(
        after > before,
        "未冻结轨正常拖动必须移动片段：before={before} after={after}"
    );
    assert!(
        !status.contains("冻结") && !status.contains("被拒"),
        "未冻结正常拖动不得出现拒绝回执：{status:?}"
    );
    save_shot(&mut h, "02_unfrozen_clip_drag_moved");
}
