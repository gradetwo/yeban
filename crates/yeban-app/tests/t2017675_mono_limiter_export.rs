//! T-FIX-2017675（审计 249 A2，裁决 4655）：单声道导出开母线限制器硬失败。
//!
//! 判据两路：
//! 1. 单声道 + 显式 limiter：必须成功导出、峰值压到限制器天花板内、
//!    且 `limiter_reductions > 0`（证明限制器真的跑过，不是静默跳过）；
//!    对照组（同工程不开限制器）峰值必须超过天花板，证明夹具是热信号。
//! 2. 单声道 + GUI 自动限制器（预检热 ⇒ 自动置 `limiter=true` 重渲染）：
//!    必须成功落盘且 `auto_limiter_engaged`，不得被自动路径带进硬失败。

use yeban_app::export_wav::{WavExportOptions, export_wav_with_sfz_file_and_assets_under_range};
use yeban_app::render_core::render_project_f32_with_assets;
use yeban_model::samples::{demo_project, demo_project_assets};
use yeban_model::{TrackKind, YebanProjectV1};

/// 母线限制器输出天花板（`yeban_dsp::limiter::LIMITER_CEILING`）。
const LIMITER_CEILING: f32 = 0.95;

const FRAMES: u64 = 48_000 * 3;

/// 热信号工程：演示工程全轨取消 mute/solo 并推高推子，
/// 使单声道母线峰值必然冲过限制器阈值与 GUI 预检阈值（−0.1 dBTP）。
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

fn mono_options(limiter: bool) -> WavExportOptions {
    WavExportOptions {
        frames: FRAMES,
        sample_rate: 48_000,
        channels: 1,
        limiter,
        ..WavExportOptions::default()
    }
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0_f32, |acc, v| acc.max(v.abs()))
}

/// 路 1：单声道 + 显式 limiter 不得硬失败，且真的压限。
#[test]
fn mono_export_with_limiter_succeeds_and_limits() {
    let project = hot_project();
    let assets = demo_project_assets();

    let dry = render_project_f32_with_assets(&project, mono_options(false), None, &assets)
        .expect("单声道无限制器导出必须成功");
    assert_eq!(dry.frames, FRAMES);
    assert_eq!(dry.samples.len(), FRAMES as usize, "单声道样本数 = 帧数");
    assert!(
        peak(&dry.samples) > LIMITER_CEILING,
        "对照组峰值 {} 必须超过天花板 {LIMITER_CEILING}，否则夹具不是热信号",
        peak(&dry.samples)
    );

    let limited = render_project_f32_with_assets(&project, mono_options(true), None, &assets)
        .expect("单声道 + limiter 导出不得硬失败（T-FIX-2017675）");
    assert_eq!(limited.frames, FRAMES);
    assert_eq!(
        limited.samples.len(),
        FRAMES as usize,
        "单声道样本数 = 帧数"
    );
    assert!(
        peak(&limited.samples) <= LIMITER_CEILING + 1.0e-6,
        "限制后峰值 {} 必须 ≤ 天花板 {LIMITER_CEILING}",
        peak(&limited.samples)
    );
    assert!(
        limited.limiter_reductions > 0,
        "limiter_reductions 必须 > 0，证明限制器真的跑过而非静默跳过"
    );
}

/// 路 2：单声道 + 自动限制器（预检热自动开）不得硬失败。
#[test]
fn mono_export_with_auto_limiter_succeeds() {
    let project = hot_project();
    let assets = demo_project_assets();
    let path = std::env::temp_dir().join(format!(
        "yeban-t2017675-mono-auto-limiter-{}.wav",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);

    let execution = export_wav_with_sfz_file_and_assets_under_range(
        &project,
        &path,
        mono_options(false),
        None,
        &assets,
        None,
        0,
        true,
    )
    .expect("单声道 + 自动限制器导出不得硬失败（T-FIX-2017675）");

    assert_eq!(execution.report.channels, 1);
    assert!(
        execution.auto_limiter_engaged,
        "热信号预检必须触发自动限制器（preflight={:?}）",
        execution.preflight_true_peak_dbfs
    );
    assert!(execution.effective_limiter);
    assert!(
        execution.report.limiter_reductions > 0,
        "自动限制器必须真的压过样本"
    );
    let _ = std::fs::remove_file(&path);
}
