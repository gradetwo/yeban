//! T-FIX-2020660 (ISS-MXX1UT31-5A3744 / ISS-MXYXY4FE-8E5275):
//! explicit GUI range export must be sample-exact (no silent 5 ms tail
//! fade), and stems progress must use honest overall percent with
//! elapsed/ETA and a named basis-render preparing stage.

// @ui-declaration-guard: T-FIX-2020660 源码接线与进度文案声明由 gui_wiring_and_progress_text_are_honest 守卫；导出行为由 exact_range 实测判据覆盖

#![allow(clippy::chunks_exact_to_as_chunks)]

use yeban_app::export_wav::WavExportOptions;
use yeban_app::render_core::render_project_f32_with_assets;
use yeban_model::samples::{demo_project, demo_project_assets};

fn render(frames: u64, exact_range: bool) -> Vec<f32> {
    let project = demo_project();
    let options = WavExportOptions {
        frames,
        sample_rate: 48_000,
        channels: 2,
        exact_range,
        ..WavExportOptions::default()
    };
    render_project_f32_with_assets(&project, options, None, &demo_project_assets())
        .expect("offline render must succeed")
        .samples
}

#[test]
fn exact_range_export_keeps_tail_samples_unfaded() {
    // Pick a loud frame from a long exact render as the range end, so the
    // legacy 5 ms fade window is guaranteed to contain audible samples
    // and the range end is before the project audible end.
    let probe = render(48_000 * 8, true);
    let loud_frame = probe
        .chunks_exact(2)
        .enumerate()
        .skip(48_000)
        .max_by(|(_, a), (_, b)| {
            let mag = |f: &[f32]| f[0].abs().max(f[1].abs());
            mag(a).total_cmp(&mag(b))
        })
        .map(|(i, _)| i as u64)
        .expect("probe render has frames");
    let frames = loud_frame + 1;
    let faded = render(frames, false);
    let exact = render(frames, true);
    let longer = render(frames + 48_000, true);
    assert_eq!(faded.len(), exact.len());
    // Prefix before the fade window is identical either way.
    let fade_start = ((frames - 240) * 2) as usize;
    assert_eq!(&faded[..fade_start], &exact[..fade_start]);
    // Legacy truncated export ends at exact zero; exact range does not
    // rewrite the tail and matches the longer render sample-for-sample.
    assert_eq!(faded[faded.len() - 2], 0.0);
    assert_eq!(faded[faded.len() - 1], 0.0);
    assert_eq!(&exact[..], &longer[..exact.len()]);
    let max_diff = faded[fade_start..]
        .iter()
        .zip(&exact[fade_start..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_diff > 1.0e-4,
        "fade window must differ, max_diff={max_diff}"
    );
}

#[test]
fn gui_wiring_and_progress_text_are_honest() {
    let read = |rel: &str| {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
            .unwrap_or_else(|e| panic!("read {rel}: {e}"))
    };
    let exports = read("src/host/exports_library.rs");
    assert_eq!(
        exports
            .matches("wav_options.exact_range = range.mode != ExportRangeMode::Full;")
            .count(),
        2,
        "preflight and real export must both set exact_range for non-full ranges"
    );
    let project_io = read("src/host/project_io.rs");
    assert!(project_io.contains("full-project basis render"));
    assert!(project_io.contains("stems_progress_timing_suffix"));
    assert!(project_io.contains("sample-exact range export (no tail fade)"));
}
