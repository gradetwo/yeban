//! Wave 12 regression tests for P0/P2/P3 closures:
//! - Inter-sample peak warning in `WavExportReport::clipping_note` when `clipped_samples == 0`.
//! - Embedded fallback factory templates when `roots.factory` is missing (diagnostic preserved).
//! - `builtin_template_archive` builds a valid starter project archive in memory.
//! - `preflight_export_metrics_with_limiter` returns post-limiter metrics and preserves cache.
//! - `ViewState::refresh_selection_in_place` switches selected track rack without full rebuild.

use std::path::Path;

use yeban_app::bridge::ViewState;
use yeban_app::export_wav::{
    WavExportOptions, WavExportReport, clear_gui_pcm_cache, preflight_export_metrics_with_limiter,
};
use yeban_app::templates::{TemplateRoots, builtin_template_archive, list_templates};
use yeban_model::{EntityId, TrackKind, TrackV3, YebanProjectV1};

#[test]
fn clipping_note_reports_inter_sample_peak_without_clipped_samples() {
    let report = WavExportReport {
        path: "out.wav".into(),
        container: "WAV",
        adm_chunks: Vec::new(),
        adm_note: String::new(),
        frames: 48_000,
        sample_rate: 48_000,
        channels: 2,
        bits: 24,
        bytes: 100,
        digest: "abc".to_owned(),
        digest_kind: "render-output",
        source: "test".to_owned(),
        audio_clips_rendered: 0,
        audio_clip_spans: 0,
        source_coexistence_notes: Vec::new(),
        audio_clips_skipped: Vec::new(),
        sfz_decoded: Vec::new(),
        sfz_fallback_sine: Vec::new(),
        clipped_samples: 0,
        true_peak_dbtp: Some(1.25),
        integrated_lufs: Some(-10.0),
        loudness_range_lu: Some(4.0),
        headroom_db: Some(-1.25),
        suggested_trim_db: 0.0,
        trim_basis_db: 1.25,
        trim_basis: "truePeakDbtp",
        loudest_source: None,
        limiter_reductions: 0,
        durability_warning: None,
        loudness: None,
        plugins_executed: Vec::new(),
        plugins_not_executed: Vec::new(),
        render_empty: false,
        overwritten: false,
        lossy_decoded: None,
    };
    let note = report
        .clipping_note()
        .expect("true_peak_dbtp > 0.0 must warn even with 0 clipped samples");
    assert!(note.contains("1.25"));
    assert!(note.contains("1.5"));
}

#[test]
fn missing_factory_template_root_keeps_diagnostic_and_provides_builtin_starters() {
    let tmp = std::env::temp_dir().join(format!(
        "yeban-wave12-missing-tpl-{}",
        EntityId::new().to_canonical_string()
    ));
    let roots = TemplateRoots {
        factory: tmp.join("factory"),
        user: tmp.join("user"),
    };
    let listing = list_templates(&roots);
    assert!(
        listing.diagnostics.iter().any(|d| d.contains("factory")),
        "missing factory root diagnostic must be preserved"
    );
    assert!(
        listing.entries.len() >= 3,
        "expected 3 builtin fallback templates, got {}",
        listing.entries.len()
    );
    for entry in &listing.entries {
        assert!(entry.valid);
        let archive = builtin_template_archive(&entry.path)
            .expect("builtin template path must materialize in memory");
        assert!(archive.project.tracks.len() >= 2);
        archive
            .project
            .validate()
            .unwrap_or_else(|e| panic!("builtin template invalid: {e:?}"));
    }
    assert!(builtin_template_archive(Path::new("nonexistent.yeban")).is_none());
}

#[test]
fn preflight_export_metrics_with_limiter_reuses_cache() {
    clear_gui_pcm_cache();
    let project = yeban_model::samples::default_project();
    let options = WavExportOptions::resolve(&project, None, None, Some(0.1), None);
    let empty_assets: &[(yeban_model::AssetHash, &[u8])] = &[];
    let first = preflight_export_metrics_with_limiter(
        &project,
        options,
        None,
        empty_assets,
        None,
        0,
        true,
        None,
    )
    .expect("first preflight");
    let second = preflight_export_metrics_with_limiter(
        &project,
        options,
        None,
        empty_assets,
        None,
        0,
        true,
        None,
    )
    .expect("second preflight");
    assert!(!first.cache_hit);
    assert!(second.cache_hit);
}

#[test]
fn view_state_refresh_selection_in_place_updates_rack_label() {
    let mut project = YebanProjectV1::default();
    let t1 = EntityId::new();
    let t2 = EntityId::new();
    project.tracks.insert(
        t1,
        TrackV3 {
            id: t1,
            name: "Alpha".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        t2,
        TrackV3 {
            id: t2,
            name: "Beta".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        },
    );
    let mut view = ViewState::from_project(&project).expect("initial view");
    assert!(view.refresh_selection_in_place(&project, Some(&t2.to_canonical_string())));
    assert_eq!(
        view.selected_track.as_deref(),
        Some(t2.to_canonical_string().as_str())
    );
    assert!(view.device_track_label.contains("Beta"));
}
