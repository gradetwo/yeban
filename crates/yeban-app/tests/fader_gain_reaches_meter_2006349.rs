//! T-FIX-2006349 — dock fader must move the same gain path as the mixer console.
//!
//! Windows on-machine finding T-WIN-VAL-20261205-099: on a track whose `TrackVolume`
//! automation lane is read-enabled, moving the track fader during playback did not
//! move either the channel meter or the master meter (the master fader did move the
//! master meter).
//!
//! Root cause: `publish_automation` sends an automation *ratio*
//! `db_to_gain(automated_db) / db_to_gain(track.volume_db)`. A fader commit that only
//! writes `track.volume_db` leaves the lane at its old absolute value, so the ratio
//! inversely cancels the fader change. The mixer-console path already shifts the lane
//! together with `Op::SetParam` (`commit_mixer_fader_volume`), but the dock fader
//! callback `on_track_volume_changed` did not call that helper.
//!
//! This criterion drives the **dock callback on a live window** and checks both the
//! model-level lane shift and the rendered output peak drop. It is red before the fix
//! (lane unchanged, output unchanged) and green after.

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::ProductionLoop;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{AutomationTarget, YebanProjectV1};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;
const DELTA_DB: f32 = -20.0;

fn target_with_volume_lane(project: &YebanProjectV1) -> yeban_model::EntityId {
    project
        .tracks
        .values()
        .find(|track| {
            track.automation_lanes.values().any(|lane| {
                lane.read_enabled && matches!(lane.target, AutomationTarget::TrackVolume { .. })
            })
        })
        .expect("fixture must have a read-enabled TrackVolume lane")
        .id
}

fn lane_values(project: &YebanProjectV1, track: yeban_model::EntityId) -> Vec<f32> {
    let target = AutomationTarget::TrackVolume { track_id: track };
    let lane = project
        .tracks
        .get(&track)
        .expect("track")
        .automation_lanes
        .get(&target)
        .expect("volume lane");
    let mut values: Vec<_> = lane.points.values().map(|point| point.value).collect();
    values.sort_by(f32::total_cmp);
    values
}

fn rendered_peak(project: &YebanProjectV1, tag: &str) -> f32 {
    let path = std::env::temp_dir().join(format!(
        "yeban-fader-{tag}-{}.wav",
        yeban_model::EntityId::new()
    ));
    let options = yeban_app::export_wav::WavExportOptions {
        frames: 48_000,
        bit_depth: yeban_render::dither::BitDepth::Float32,
        ..yeban_app::export_wav::WavExportOptions::default()
    };
    yeban_app::export_wav::export_wav(project, &path, options).expect("导出必须成功");
    let (samples, _rate, _desc) = yeban_render::wav::read_plain_wav_mono_f32(&path).expect("读回");
    let _ = std::fs::remove_file(path);
    samples.iter().fold(0.0_f32, |max, s| max.max(s.abs()))
}

#[test]
fn dock_fader_shifts_volume_lane_and_the_rendered_output_follows() {
    let project = yeban_model::samples::filled_project();
    let track = target_with_volume_lane(&project);
    let before_lane = lane_values(&project, track);
    let before_peak = rendered_peak(&project, "before");
    let old_db = project.tracks.get(&track).expect("track").volume_db;
    let new_db = old_db + DELTA_DB;

    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<fader-2006349>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let project_rc = Rc::new(RefCell::new(project.clone()));

    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("活窗口");
    let ui = live.ui();
    host::apply_language(ui, yeban_app::cli::Language::ZhCn);
    host::wire_transport(
        ui,
        Rc::clone(&engine),
        Some(Rc::clone(&project_rc)),
        Some(Rc::clone(&undo)),
    );
    host::wire_view_callbacks(ui);
    host::wire_keys(
        ui,
        Rc::new(RefCell::new(InputContext::default())),
        Some(Rc::clone(&undo)),
        Some(Rc::clone(&engine)),
        Some(Rc::clone(&project_rc)),
    );
    host::wire_mixer_edit(ui, &undo);
    host::wire_track_strip(ui, &undo);
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        Rc::new(yeban_app::file_picker::NoPicker),
    );

    // Dock fader: 1-based track id, same call shape as the production UI.
    ui.invoke_track_volume_changed(1, new_db);
    let after = undo.try_project().expect("工程仍在");
    let after_lane = lane_values(&after, track);
    let after_peak = rendered_peak(&after, "after");

    assert_eq!(after_lane.len(), before_lane.len(), "泳道点数不变");
    for (old, new) in before_lane.iter().zip(after_lane.iter()) {
        assert!(
            (new - old - DELTA_DB).abs() < 0.01,
            "推子改动必须平移音量曲线：old={old} new={new} delta={DELTA_DB}"
        );
    }
    let drop = 20.0 * (before_peak / after_peak).log10();
    assert!(
        (drop - (-DELTA_DB)).abs() <= 1.0,
        "输出峰值必须随推子下降约 {} dB：before={before_peak} after={after_peak} drop={drop} dB",
        -DELTA_DB
    );
}
