//! T-FIX-2016833：离线导出漏片段 pan。
//!
//! 判据：含**非居中 clip pan** 的工程，离线导出的左右声道必须与实时监听同口径
//! （逐片段等功率 −3 dB 声像，再与轨道声像复合），而不是只乘轨道声像。

use std::sync::Arc;

use yeban_app::export_wav::WavExportOptions;
use yeban_app::render_core::render_project_f32_with_assets;
use yeban_engine::audio_clip::{AudioPcm, mix_into, project_audio_clips};
use yeban_engine::mixer::{PanLaw, centered_pan_gains};
use yeban_model::samples::{demo_project, demo_project_assets};
use yeban_model::{ClipContent, EntityId, TrackKind, YebanProjectV1};
use yeban_render::dither::PcmBuffer;
use yeban_render::wav::read_plain_wav_bytes;

/// 交织 PCM ⇒ 归一化 `f32`（与离线 `normalize_samples` 同口径）。
fn normalized(buffer: &PcmBuffer) -> Vec<f32> {
    let scale = match buffer.depth() {
        yeban_render::dither::BitDepth::Float32 => 1.0_f32,
        depth => 1.0_f32 / depth.scale(),
    };
    match buffer {
        PcmBuffer::Int16(values) => values.iter().map(|v| f32::from(*v) * scale).collect(),
        PcmBuffer::Int24(values) => values.iter().map(|v| *v as f32 * scale).collect(),
        PcmBuffer::Float32(values) => values.iter().map(|v| *v * scale).collect(),
    }
}

/// 演示工程里第一条音频摆放：(轨道, 片段, 资产)。
fn first_audio_placement(project: &YebanProjectV1) -> (EntityId, EntityId, yeban_model::AssetHash) {
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let ClipContent::Audio { asset, .. } = &entry.content else {
                continue;
            };
            return (*track_id, entry.id, asset.clone());
        }
    }
    panic!("演示工程必须有音频摆放");
}

/// 只留一条音频轨可闻，片段 pan 设成 `clip_pan`，轨道声像居中、推子 0 dB。
fn solo_audio_track(clip_pan: f32) -> (YebanProjectV1, EntityId, yeban_model::AssetHash) {
    let mut project = demo_project();
    let (track_id, clip_id, asset) = first_audio_placement(&project);
    for (id, track) in &mut project.tracks {
        if track.kind != TrackKind::Master {
            track.mute = *id != track_id;
        }
    }
    let track = project.tracks.get_mut(&track_id).expect("音频轨必须存在");
    track.pan = 0.0;
    track.volume_db = 0.0;
    track.automation_lanes.clear();
    let entry = project.clip_pool.get_mut(&clip_id).expect("片段必须存在");
    match &mut entry.content {
        ClipContent::Audio { pan, .. } => *pan = clip_pan,
        other => panic!("必须是音频片段: {other:?}"),
    }
    (project, track_id, asset)
}

fn render(project: &YebanProjectV1) -> Vec<f32> {
    let options = WavExportOptions {
        frames: 48_000 * 3,
        sample_rate: 48_000,
        channels: 2,
        ..WavExportOptions::default()
    };
    render_project_f32_with_assets(project, options, None, &demo_project_assets())
        .expect("离线导出必须成功")
        .samples
}

/// 实时监听口径：引擎 span 混音（含片段 pan）再乘轨道声像。
fn realtime_sample_pairs(
    project: &YebanProjectV1,
    track_id: EntityId,
    frames: usize,
) -> (Vec<f32>, Vec<f32>) {
    let assets = demo_project_assets();
    let (asset, bytes) = assets.first().expect("演示资产必须存在");
    let (format, buffer) = read_plain_wav_bytes(bytes).expect("演示 WAV 必须可读");
    let channels = format.channels.max(1);
    let pcm = Arc::new(
        AudioPcm::new(Arc::from(normalized(&buffer)), channels, format.sample_rate)
            .expect("实时 PCM 必须合法"),
    );
    let clips = project_audio_clips(project);
    let mut schedule = clips.get(&track_id).expect("实时排程必须有该轨").clone();
    schedule.attach_pcm(asset, &pcm);
    let mut left = vec![0.0_f32; frames];
    let mut right = vec![0.0_f32; frames];
    mix_into(&schedule, 0, &mut left, &mut right);
    let track = project.tracks.get(&track_id).expect("轨道必须存在");
    let (pan_l, pan_r) =
        centered_pan_gains(track.pan, PanLaw::from_model(project.audio_config.pan_law));
    for value in &mut left {
        *value *= pan_l;
    }
    for value in &mut right {
        *value *= pan_r;
    }
    (left, right)
}

/// clip pan = −1（全左）：右声道必须静音，左声道与实时监听逐样本一致。
#[test]
fn offline_export_applies_clip_pan_hard_left_like_realtime() {
    let (project, track_id, _asset) = solo_audio_track(-1.0);
    let samples = render(&project);
    let frames = samples.len() / 2;
    let (rt_left, rt_right) = realtime_sample_pairs(&project, track_id, frames);

    let mut peak_right = 0.0_f32;
    let mut peak_left = 0.0_f32;
    for frame in 0..frames {
        let (l, r) = (samples[frame * 2], samples[frame * 2 + 1]);
        peak_left = peak_left.max(l.abs());
        peak_right = peak_right.max(r.abs());
        assert!(
            (l - rt_left[frame]).abs() <= 1e-6,
            "帧 {frame}：离线左声道 {l} 必须等于实时监听 {}",
            rt_left[frame]
        );
    }
    assert!(
        peak_left > 1e-3,
        "全左的片段必须真的出声，实测峰 {peak_left}"
    );
    assert!(
        peak_right <= 1e-6,
        "全左片段右声道必须静音（旧实现会漏掉片段 pan 而两侧都出声），实测峰 {peak_right}"
    );
    let _ = rt_right;
}

/// clip pan = +0.5：左右比必须等于等功率声像比（与实时监听逐样本一致）。
#[test]
fn offline_export_balances_clip_pan_like_realtime() {
    let (project, track_id, _asset) = solo_audio_track(0.5);
    let samples = render(&project);
    let frames = samples.len() / 2;
    let (rt_left, rt_right) = realtime_sample_pairs(&project, track_id, frames);

    let mut peak_left = 0.0_f32;
    let mut peak_right = 0.0_f32;
    for frame in 0..frames {
        let (l, r) = (samples[frame * 2], samples[frame * 2 + 1]);
        peak_left = peak_left.max(l.abs());
        peak_right = peak_right.max(r.abs());
        assert!(
            (l - rt_left[frame]).abs() <= 1e-6 && (r - rt_right[frame]).abs() <= 1e-6,
            "帧 {frame}：离线 ({l},{r}) 必须等于实时 ({},{})",
            rt_left[frame],
            rt_right[frame]
        );
    }
    let (expect_l, expect_r) = centered_pan_gains(0.5, PanLaw::ConstantPowerMinus3dB);
    let ratio = peak_right / peak_left;
    assert!(
        (ratio - expect_r / expect_l).abs() <= 0.01,
        "右/左峰比必须等于等功率声像比 {}，实测 {ratio}",
        expect_r / expect_l
    );
}
