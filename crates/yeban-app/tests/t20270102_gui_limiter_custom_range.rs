//! T-FIX-2021309: GUI export with Master Limiter On + Custom 1.000s range
//! failed RENDER_FAILED (limiter compensation needs 48000+33 frames, plan
//! only gave 48000). The pre-limiter PCM render must not apply the limiter
//! itself (which truncates to requested frames) before the export path
//! applies it again needing the lookahead frames.

use yeban_app::export_wav::{
    WavExportOptions, clear_gui_pcm_cache, export_wav_with_sfz_file_and_assets_under_range,
    preflight_export_metrics,
};
use yeban_model::samples::{demo_project, demo_project_assets};
use yeban_model::{TrackKind, YebanProjectV1};

fn hot_project() -> YebanProjectV1 {
    let mut project = demo_project();
    for track in project.tracks.values_mut() {
        if track.kind != TrackKind::Master {
            track.mute = false;
            track.solo = false;
            track.volume_db = 18.0;
        }
    }
    project
}

fn options(limiter: bool) -> WavExportOptions {
    WavExportOptions {
        frames: 48_000,
        sample_rate: 48_000,
        channels: 2,
        limiter,
        exact_range: true,
        ..WavExportOptions::default()
    }
}

#[test]
fn gui_export_limiter_on_custom_one_second_succeeds() {
    clear_gui_pcm_cache();
    let project = hot_project();
    let assets = demo_project_assets();

    // Preflight with limiter on (dialog live measurement) must not fail.
    let metrics = preflight_export_metrics(&project, options(true), None, &assets, None, 0, None)
        .expect("preflight with limiter on must succeed");
    assert!(metrics.limiter_engaged);

    let path = std::env::temp_dir().join(format!(
        "yeban-t2021309-limiter-custom-{}.wav",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let execution = export_wav_with_sfz_file_and_assets_under_range(
        &project,
        &path,
        options(true),
        None,
        &assets,
        None,
        0,
        false,
    )
    .expect("GUI export limiter on + custom 1.000s must not RENDER_FAILED");
    assert_eq!(execution.report.frames, 48_000);
    assert!(execution.effective_limiter);
    assert!(
        execution.report.limiter_reductions > 0,
        "limiter must actually run on hot signal"
    );
    let _ = std::fs::remove_file(&path);

    // Toggling limiter off then on again reuses cached pre-limiter PCM and
    // must still succeed (cache must hold frames+lookahead, un-limited).
    let path2 = std::env::temp_dir().join(format!(
        "yeban-t2021309-limiter-custom2-{}.wav",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path2);
    export_wav_with_sfz_file_and_assets_under_range(
        &project,
        &path2,
        options(false),
        None,
        &assets,
        None,
        0,
        false,
    )
    .expect("limiter off export must succeed");
    let again = export_wav_with_sfz_file_and_assets_under_range(
        &project,
        &path2,
        options(true),
        None,
        &assets,
        None,
        0,
        false,
    )
    .expect("limiter on after cache reuse must succeed");
    assert_eq!(again.report.frames, 48_000);
    let _ = std::fs::remove_file(&path2);
}
