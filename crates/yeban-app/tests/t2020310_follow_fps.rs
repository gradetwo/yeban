//! T-FIX-2020310：钢琴卷帘播放跟随帧率回归（4 轨、约 1024 可见音符）。
//! 无头 LivePort 软件光栅化；逐帧推进 scroll 并 capture，打印 apply/render 分段耗时。

use std::collections::BTreeMap;
use std::time::Instant;

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::ids::EntityId;
use yeban_model::music::MidiNote;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackKind, TrackV3};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn fixture_project() -> yeban_model::YebanProjectV1 {
    let mut project = yeban_model::samples::default_project();
    for ti in 0..4_u64 {
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut notes = BTreeMap::new();
        for i in 0..1024_u64 {
            let id = EntityId::new();
            let pitch = (52 + ((i + ti * 3) % 16)) as u8;
            notes.insert(id, MidiNote::new(id, i * 60, pitch, 55));
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("Clip{ti}"),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: format!("Track{ti}"),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 16 * 4 * 960,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        project.routing_graph.nodes.push(track_id);
    }
    project
}

#[test]
fn follow_scroll_frame_budget() {
    let project = fixture_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1510, 764), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("ui");
    let ui = port.ui();
    ui.set_show_lower_dock(true);
    ui.set_console_tab(0);
    host::apply_view(ui, &view, 1510.0, 0.0);
    port.window().request_redraw();
    let _ = port.window().capture().expect("warm capture");
    let visible = ui.get_note_ulids().row_count();
    println!(
        "t2020310 visible={visible} tpp={} notes_total={}",
        view.ticks_per_pixel,
        view.notes.len()
    );

    // 纯平移帧：positions 模型不得重写，只改 pan offset。
    let pos_before: Vec<f32> = (0..ui.get_note_positions().row_count())
        .filter_map(|i| ui.get_note_positions().row_data(i))
        .collect();
    let offset_before = ui.get_note_pan_offset();
    host::apply_scroll_view(ui, &view, 1510.0, 8.0);
    let pos_after: Vec<f32> = (0..ui.get_note_positions().row_count())
        .filter_map(|i| ui.get_note_positions().row_data(i))
        .collect();
    assert_eq!(pos_before, pos_after, "pure pan must not rewrite positions");
    assert!(
        (ui.get_note_pan_offset() - (offset_before - 8.0)).abs() < 0.01,
        "pan offset must track scroll: before={offset_before} after={}",
        ui.get_note_pan_offset()
    );

    // 跟随播放：每帧 scroll 前进 8px（约 120bpm 下的典型跟随步进量级），
    // 先测 apply_scroll_view 本身，再测 capture（软件光栅化整窗）。
    let frames = 120_u32;
    let mut scroll = 0.0_f32;
    let mut apply_total = std::time::Duration::ZERO;
    let mut capture_total = std::time::Duration::ZERO;
    let mut apply_max = std::time::Duration::ZERO;
    for _ in 0..frames {
        scroll += 8.0;
        let t0 = Instant::now();
        host::apply_scroll_view(ui, &view, 1510.0, scroll);
        let apply_elapsed = t0.elapsed();
        apply_total += apply_elapsed;
        apply_max = apply_max.max(apply_elapsed);
        port.window().request_redraw();
        let t1 = Instant::now();
        let _ = port.window().capture().expect("frame capture");
        capture_total += t1.elapsed();
    }
    let apply_avg_ms = apply_total.as_secs_f64() * 1000.0 / f64::from(frames);
    let capture_avg_ms = capture_total.as_secs_f64() * 1000.0 / f64::from(frames);
    let frame_avg_ms = apply_avg_ms + capture_avg_ms;
    println!(
        "t2020310 frames={frames} apply_avg_ms={apply_avg_ms:.3} apply_max_ms={:.3} capture_avg_ms={capture_avg_ms:.3} frame_avg_ms={frame_avg_ms:.3} fps={:.2} visible_end={}",
        apply_max.as_secs_f64() * 1000.0,
        1000.0 / frame_avg_ms,
        ui.get_note_ulids().row_count()
    );
    // 回归守卫：apply 本身不得吃掉整帧预算（60fps = 16.7ms）；光栅化为软件路径，
    // 只登记不设硬门，避免 CI 机器差异误报。
    assert!(
        apply_avg_ms < 8.0,
        "apply_scroll_view avg {apply_avg_ms:.3}ms exceeds half frame budget"
    );
}
