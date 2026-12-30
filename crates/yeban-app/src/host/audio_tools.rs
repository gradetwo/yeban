//! 音频片段 GUI 工具箱：频谱降噪（P3-1 #3）、静音剪切/首尾裁剪（P3-1 #4）
//! 与纯 Rust 零权重 4 轨 Stem 分离（P3-1 #2）。

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use slint::ComponentHandle as _;
use yeban_dsp::denoise::{SpectralDenoiseConfig, spectral_denoise_mono};
use yeban_dsp::silence::{SilenceOptions, detect_active_regions, trim_silence_bounds};
use yeban_dsp::stem_sep::{StemSeparationConfig, separate_stems_stereo};
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MediaKind, Op,
    PPQ, TrackKind, TrackV3, YebanProjectV1,
};

use super::{MainWindow, UndoPort, now_ms, refresh_undo_window, report_notice};

static AUDIO_TOOL_JOB_SEQ: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static AUDIO_TOOL_PORTS: std::cell::RefCell<BTreeMap<u64, Weak<UndoPort>>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
}

fn next_job_id(port: &Rc<UndoPort>) -> u64 {
    let id = AUDIO_TOOL_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    AUDIO_TOOL_PORTS.with(|map| {
        map.borrow_mut().insert(id, Rc::downgrade(port));
    });
    id
}

fn take_job_port(id: u64) -> Option<Rc<UndoPort>> {
    AUDIO_TOOL_PORTS.with(|map| map.borrow_mut().remove(&id)?.upgrade())
}

/// 将立体声 PCM 编码为 32-bit float WAV 字节流。
pub fn encode_pcm_to_wav_bytes(
    left: &[f32],
    right: &[f32],
    sample_rate: u32,
) -> Result<Vec<u8>, String> {
    let frames = left.len().min(right.len());
    let mut bytes = Vec::with_capacity(frames.saturating_mul(8) + 64);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sample_rate.max(1),
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    {
        let mut cursor = Cursor::new(&mut bytes);
        let mut writer = hound::WavWriter::new(&mut cursor, spec)
            .map_err(|e| crate::trf!("创建 WAV 编码器失败: {}", e))?;
        for i in 0..frames {
            writer
                .write_sample(left[i])
                .map_err(|e| crate::trf!("写入左声道样本失败: {}", e))?;
            writer
                .write_sample(right[i])
                .map_err(|e| crate::trf!("写入右声道样本失败: {}", e))?;
        }
        writer
            .finalize()
            .map_err(|e| crate::trf!("收尾 WAV 失败: {}", e))?;
    }
    Ok(bytes)
}

/// 生成音频资产的 `project.assets` 索引项：与导入/录音共用同一套 `SetAsset` 口径，
/// 但 `original_path` 用内容哈希生成稳定路径（不把运行机临时目录写进工程），
/// `license` 明确为 `generated`，`frames`/`sample_rate` 取编码时的实测值。
pub(super) fn generated_audio_asset_op(
    asset_hash: &AssetHash,
    byte_len: u64,
    frames: u64,
    sample_rate: u32,
) -> Op {
    Op::SetAsset {
        asset_hash: asset_hash.clone(),
        old_asset: None,
        new_asset: AssetMetadata {
            hash: asset_hash.clone(),
            original_path: format!("generated/{}.wav", asset_hash.as_str()),
            byte_len,
            media_kind: MediaKind::Audio,
            license: "generated".to_owned(),
            frames: Some(frames),
            sample_rate: Some(sample_rate.max(1)),
        },
    }
}

/// 纯函数：为“在同一轨生成新音频片段”的工具（频谱降噪、人声去噪）规划提交操作。
/// 若资产索引尚未登记，先发 `Op::SetAsset { old_asset: None, .. }`，再 `AddClip` +
/// `AddClipPlacement`；已登记（同内容去重命中）时只追加片段，避免 `SetAsset`
/// postcondition 拒绝。调用方负责把同样的字节 `insert_asset` 进资产池。
#[allow(clippy::too_many_arguments)]
pub fn plan_generated_audio_clip_ops(
    clip_name: &str,
    asset_hash: AssetHash,
    wav_bytes: &[u8],
    frames: u64,
    sample_rate: u32,
    indexed_assets: &BTreeSet<AssetHash>,
    track_id: EntityId,
    start_tick: u64,
    duration_ticks: u64,
) -> Vec<Op> {
    let mut ops = Vec::with_capacity(3);
    if !indexed_assets.contains(&asset_hash) {
        ops.push(generated_audio_asset_op(
            &asset_hash,
            u64::try_from(wav_bytes.len()).unwrap_or(u64::MAX),
            frames,
            sample_rate,
        ));
    }
    let clip_id = EntityId::new();
    ops.push(Op::AddClip {
        clip: ClipPoolEntry {
            id: clip_id,
            name: clip_name.to_owned(),
            content: ClipContent::Audio {
                asset: asset_hash,
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        },
    });
    ops.push(Op::AddClipPlacement {
        track_id,
        placement: ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick,
            duration_ticks: duration_ticks.max(1),
            source_start_samples: Some(0),
            ..ClipPlacement::default()
        },
    });
    ops
}

/// 纯函数：为 4 轨 Stem 分离规划 `SetAsset`（每项一次）、新轨、片段与摆放。
/// 同一批里内容相同的 stem 只登记一次索引；`indexed_assets` 是提交前工程已有的
/// 资产索引集合，命中时不再重复发 `SetAsset`。
pub fn plan_generated_stem_ops(
    clip_name: &str,
    stems: &[(String, AssetHash, u64, u64, u32)],
    indexed_assets: &BTreeSet<AssetHash>,
    start_tick: u64,
    duration_ticks: u64,
) -> Vec<Op> {
    let mut ops = Vec::with_capacity(stems.len().saturating_mul(4));
    let mut indexed_in_batch = BTreeSet::new();
    for (stem_name, asset_hash, byte_len, frames, sample_rate) in stems {
        if !indexed_assets.contains(asset_hash) && indexed_in_batch.insert(asset_hash.clone()) {
            ops.push(generated_audio_asset_op(
                asset_hash,
                *byte_len,
                *frames,
                *sample_rate,
            ));
        }
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let name = format!("{clip_name} - {stem_name}");
        ops.push(Op::AddTrack {
            track: TrackV3 {
                id: track_id,
                name: name.clone(),
                kind: TrackKind::Audio,
                ..TrackV3::default()
            },
            index: None,
        });
        ops.push(Op::AddClip {
            clip: ClipPoolEntry {
                id: clip_id,
                name,
                content: ClipContent::Audio {
                    asset: asset_hash.clone(),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        });
        ops.push(Op::AddClipPlacement {
            track_id,
            placement: ClipPlacement {
                id: EntityId::new(),
                clip_id,
                start_tick,
                duration_ticks: duration_ticks.max(1),
                source_start_samples: Some(0),
                ..ClipPlacement::default()
            },
        });
    }
    ops
}

/// 对立体声 PCM 执行 STFT 频谱降噪（L/R 独立处理）。
#[must_use]
pub fn denoise_stereo_pcm(
    left: &[f32],
    right: &[f32],
    sample_rate: u32,
    cfg: &SpectralDenoiseConfig,
) -> (Vec<f32>, Vec<f32>) {
    let out_l = spectral_denoise_mono(left, sample_rate, cfg);
    let out_r = spectral_denoise_mono(right, sample_rate, cfg);
    (out_l, out_r)
}

/// 纯函数：根据检测到的有效区间无损规划 `Op::RemoveClipPlacement` + `Op::AddClipPlacement`。
///
/// `trim_only == true` 时只裁掉首尾静音（保留单个有效片段）；
/// `trim_only == false` 时按静音间隔拆分为多个连续摆放。
pub fn plan_silence_clip_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    placement_id: EntityId,
    mono_samples: &[f32],
    sample_rate: u32,
    trim_only: bool,
) -> Result<Vec<Op>, String> {
    let track = project
        .tracks
        .get(&track_id)
        .ok_or_else(|| crate::tr!("找不到目标轨道"))?;
    let placement = track
        .clips
        .get(&placement_id)
        .ok_or_else(|| crate::tr!("找不到目标音频片段摆放"))?;
    if sample_rate == 0 || mono_samples.is_empty() {
        return Err(crate::tr!("音频样本为空或采样率无效"));
    }

    let opts = SilenceOptions::default();
    let regions = if trim_only {
        match trim_silence_bounds(mono_samples, sample_rate, &opts) {
            Some(r) => vec![r],
            None => Vec::new(),
        }
    } else {
        detect_active_regions(mono_samples, sample_rate, &opts)
    };
    if regions.is_empty() {
        return Err(crate::tr!("未检测到高于静音阈值的有效音频区间"));
    }

    let tempo = project.tempo();
    let mut ops = vec![Op::RemoveClipPlacement {
        track_id,
        placement_id,
        previous_placement: *placement,
        previous_cue: project.placement_cues.get(&placement_id).cloned(),
    }];
    for region in regions {
        if region.end <= region.start {
            continue;
        }
        let start_micros = (region.start as f64 / f64::from(sample_rate) * 1_000_000.0)
            .round()
            .max(0.0) as u64;
        let end_micros = (region.end as f64 / f64::from(sample_rate) * 1_000_000.0)
            .round()
            .max(0.0) as u64;
        let start_offset_ticks = tempo.ticks_at_micros(start_micros, PPQ).unwrap_or(0);
        let end_offset_ticks = tempo
            .ticks_at_micros(end_micros, PPQ)
            .unwrap_or(start_offset_ticks + 1)
            .max(start_offset_ticks + 1);
        let new_duration = end_offset_ticks.saturating_sub(start_offset_ticks).max(1);
        let new_placement = ClipPlacement {
            id: EntityId::new(),
            clip_id: placement.clip_id,
            start_tick: placement.start_tick.saturating_add(start_offset_ticks),
            duration_ticks: new_duration,
            source_start_samples: Some(
                placement
                    .source_start_samples
                    .unwrap_or(0)
                    .saturating_add(region.start as u64),
            ),
            loop_config: placement.loop_config,
            muted: placement.muted,
            solo: placement.solo,
            offset_samples: placement.offset_samples,
            fade_in_ticks: placement.fade_in_ticks,
            fade_out_ticks: placement.fade_out_ticks,
        };
        ops.push(Op::AddClipPlacement {
            track_id,
            placement: new_placement,
        });
    }
    if ops.len() <= 1 {
        return Err(crate::tr!("未能生成有效片段"));
    }
    Ok(ops)
}

#[derive(Clone)]
struct SelectedAudioClipInfo {
    track_id: EntityId,
    placement_id: EntityId,
    clip_name: String,
    asset_hash: AssetHash,
    start_tick: u64,
    duration_ticks: u64,
}

fn find_selected_audio_clip(ui: &MainWindow, port: &UndoPort) -> Option<SelectedAudioClipInfo> {
    let selected_clip_ulid = ui.get_selected_clip_ulid().to_string();
    let selected_track_idx = ui.get_selected_track_index().saturating_sub(1);
    port.with_project(|project| {
        if let Ok(target_pid) = selected_clip_ulid.parse::<EntityId>() {
            for (tid, track) in &project.tracks {
                if let Some(placement) = track.clips.get(&target_pid)
                    && let Some(entry) = project.clip_pool.get(&placement.clip_id)
                    && let ClipContent::Audio { asset, .. } = &entry.content
                {
                    return Some(SelectedAudioClipInfo {
                        track_id: *tid,
                        placement_id: *target_pid_ref(&target_pid),
                        clip_name: entry.name.clone(),
                        asset_hash: asset.clone(),
                        start_tick: placement.start_tick,
                        duration_ticks: placement.duration_ticks,
                    });
                }
            }
        }
        let ids = project.display_track_ids();
        let tid = ids
            .get(usize::try_from(selected_track_idx).unwrap_or(0))
            .copied()
            .or_else(|| {
                ids.iter()
                    .copied()
                    .find(|id| project.tracks.get(id).is_some_and(|t| !t.clips.is_empty()))
            })?;
        let track = project.tracks.get(&tid)?;
        for (pid, placement) in &track.clips {
            if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                && let ClipContent::Audio { asset, .. } = &entry.content
            {
                return Some(SelectedAudioClipInfo {
                    track_id: tid,
                    placement_id: *pid,
                    clip_name: entry.name.clone(),
                    asset_hash: asset.clone(),
                    start_tick: placement.start_tick,
                    duration_ticks: placement.duration_ticks,
                });
            }
        }
        None
    })
    .flatten()
}

const fn target_pid_ref(id: &EntityId) -> &EntityId {
    id
}

type DecodedStereoMono = (Vec<f32>, Vec<f32>, Vec<f32>, u32);
type StemWavEntry = (String, Vec<u8>, u64, u32);

fn decode_stereo_and_mono(raw: &[u8]) -> Result<DecodedStereoMono, String> {
    let decoded = yeban_decode::decode_bytes(raw, &yeban_decode::DecodeOptions::default())
        .map_err(|e| crate::trf!("解码音频失败: {}", e))?;
    let sr = decoded.sample_rate().max(1);
    let ch = usize::from(decoded.channels().max(1));
    let samples = decoded.samples();
    let frames = samples.len() / ch;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    let mut mono = Vec::with_capacity(frames);
    for frame in 0..frames {
        let l = samples[frame * ch];
        let r = if ch >= 2 { samples[frame * ch + 1] } else { l };
        left.push(l);
        right.push(r);
        mono.push(0.5 * (l + r));
    }
    Ok((left, right, mono, sr))
}

/// P3-1 #3: 频谱降噪（STFT Wiener 抑制）——异步后台执行，无损生成新音频片段。
pub(super) fn dispatch_audio_spectral_denoise(ui: &MainWindow, port: &Rc<UndoPort>) {
    let Some(info) = find_selected_audio_clip(ui, port) else {
        report_notice(ui, &crate::tr!("请先选中包含音频片段的轨道或片段"), true);
        return;
    };
    let Some(raw_bytes) = port.asset_bytes_shared(&info.asset_hash) else {
        report_notice(ui, &crate::tr!("未在资产池中找到音频字节，无法降噪"), true);
        return;
    };
    let job_id = next_job_id(port);
    let weak_ui = ui.as_weak();
    report_notice(ui, &crate::tr!("正在执行频谱降噪…"), false);
    let _ = std::thread::Builder::new()
        .name("yeban-spectral-denoise".to_owned())
        .spawn(move || {
            let result = (|| -> Result<(Vec<u8>, u64, u32), String> {
                let (left, right, _, sr) = decode_stereo_and_mono(&raw_bytes)?;
                let (den_l, den_r) =
                    denoise_stereo_pcm(&left, &right, sr, &SpectralDenoiseConfig::default());
                let frames = den_l.len().min(den_r.len()) as u64;
                let wav = encode_pcm_to_wav_bytes(&den_l, &den_r, sr)?;
                Ok((wav, frames, sr))
            })();
            let _ = weak_ui.upgrade_in_event_loop(move |ui| {
                let Some(port) = take_job_port(job_id) else {
                    return;
                };
                match result {
                    Ok((wav_bytes, frames, sample_rate)) => {
                        let hash = AssetHash::of_bytes(&wav_bytes);
                        let indexed_assets = port
                            .with_project(|project| project.assets.keys().cloned().collect())
                            .unwrap_or_default();
                        let ops = plan_generated_audio_clip_ops(
                            &crate::trf!("{}（降噪）", info.clip_name),
                            hash.clone(),
                            &wav_bytes,
                            frames,
                            sample_rate,
                            &indexed_assets,
                            info.track_id,
                            info.start_tick,
                            info.duration_ticks.max(1),
                        );
                        port.insert_asset(hash, wav_bytes);
                        if port
                            .commit_ops(now_ms(), "spectral denoise clip", ops)
                            .is_ok()
                        {
                            refresh_undo_window(&ui, &port, true);
                            report_notice(&ui, &crate::tr!("频谱降噪完成，已生成新片段"), false);
                        } else {
                            report_notice(&ui, &crate::tr!("频谱降噪结果提交失败"), true);
                        }
                    }
                    Err(msg) => report_notice(&ui, &msg, true),
                }
            });
        });
}

/// P3-1 #4: 静音剪切 / 首尾静音裁剪 —— 无损调整片段摆放，可撤销。
pub(super) fn dispatch_audio_silence_edit(ui: &MainWindow, port: &Rc<UndoPort>, trim_only: bool) {
    let Some(info) = find_selected_audio_clip(ui, port) else {
        report_notice(ui, &crate::tr!("请先选中包含音频片段的轨道或片段"), true);
        return;
    };
    let Some(raw_bytes) = port.asset_bytes_shared(&info.asset_hash) else {
        report_notice(ui, &crate::tr!("未在资产池中找到音频字节"), true);
        return;
    };
    let job_id = next_job_id(port);
    let weak_ui = ui.as_weak();
    let label = if trim_only {
        crate::tr!("正在裁剪首尾静音…")
    } else {
        crate::tr!("正在按静音拆分片段…")
    };
    report_notice(ui, &label, false);
    let _ = std::thread::Builder::new()
        .name("yeban-silence-edit".to_owned())
        .spawn(move || {
            let result = decode_stereo_and_mono(&raw_bytes).map(|(_, _, mono, sr)| (mono, sr));
            let _ = weak_ui.upgrade_in_event_loop(move |ui| {
                let Some(port) = take_job_port(job_id) else {
                    return;
                };
                match result {
                    Ok((mono, sr)) => {
                        let ops_res = port.with_project(|project| {
                            plan_silence_clip_ops(
                                project,
                                info.track_id,
                                info.placement_id,
                                &mono,
                                sr,
                                trim_only,
                            )
                        });
                        match ops_res {
                            Some(Ok(ops)) => {
                                let count = ops.len().saturating_sub(1);
                                let history_label = if trim_only {
                                    "trim silence"
                                } else {
                                    "strip silence"
                                };
                                if port.commit_ops(now_ms(), history_label, ops).is_ok() {
                                    refresh_undo_window(&ui, &port, true);
                                    report_notice(
                                        &ui,
                                        &crate::trf!("静音处理完成，保留 {} 个有效片段", count),
                                        false,
                                    );
                                } else {
                                    report_notice(&ui, &crate::tr!("静音处理提交失败"), true);
                                }
                            }
                            Some(Err(msg)) => report_notice(&ui, &msg, true),
                            None => report_notice(&ui, &crate::tr!("无法读取工程状态"), true),
                        }
                    }
                    Err(msg) => report_notice(&ui, &msg, true),
                }
            });
        });
}

/// P3-1 #2: 纯 Rust 零权重 4 轨 Stem 分离（STFT HPSS + Mid/Side + 低频分频）。
pub(super) fn dispatch_audio_separate_stems(ui: &MainWindow, port: &Rc<UndoPort>) {
    let Some(info) = find_selected_audio_clip(ui, port) else {
        report_notice(ui, &crate::tr!("请先选中包含音频片段的轨道或片段"), true);
        return;
    };
    let Some(raw_bytes) = port.asset_bytes_shared(&info.asset_hash) else {
        report_notice(ui, &crate::tr!("未在资产池中找到音频字节，无法分离"), true);
        return;
    };
    let job_id = next_job_id(port);
    let weak_ui = ui.as_weak();
    report_notice(ui, &crate::tr!("正在执行 4 轨 Stem 分离…"), false);
    let _ = std::thread::Builder::new()
        .name("yeban-stem-sep".to_owned())
        .spawn(move || {
            let result = (|| -> Result<Vec<StemWavEntry>, String> {
                let (left, right, _, sr) = decode_stereo_and_mono(&raw_bytes)?;
                let stems =
                    separate_stems_stereo(&left, &right, sr, &StemSeparationConfig::default());
                let items = [
                    (crate::tr!("鼓组"), stems.drums),
                    (crate::tr!("贝斯"), stems.bass),
                    (crate::tr!("人声"), stems.vocals),
                    (crate::tr!("其他"), stems.other),
                ];
                let mut out = Vec::with_capacity(4);
                for (stem_name, (sl, sr_ch)) in items {
                    let frames = sl.len().min(sr_ch.len()) as u64;
                    let wav = encode_pcm_to_wav_bytes(&sl, &sr_ch, sr)?;
                    out.push((stem_name, wav, frames, sr));
                }
                Ok(out)
            })();
            let _ = weak_ui.upgrade_in_event_loop(move |ui| {
                let Some(port) = take_job_port(job_id) else {
                    return;
                };
                match result {
                    Ok(stems) => {
                        let indexed_assets = port
                            .with_project(|project| project.assets.keys().cloned().collect())
                            .unwrap_or_default();
                        let mut planned = Vec::with_capacity(stems.len());
                        for (stem_name, wav_bytes, frames, sample_rate) in stems {
                            let hash = AssetHash::of_bytes(&wav_bytes);
                            let byte_len = u64::try_from(wav_bytes.len()).unwrap_or(u64::MAX);
                            planned.push((stem_name, hash.clone(), byte_len, frames, sample_rate));
                            port.insert_asset(hash, wav_bytes);
                        }
                        let ops = plan_generated_stem_ops(
                            &info.clip_name,
                            &planned,
                            &indexed_assets,
                            info.start_tick,
                            info.duration_ticks.max(1),
                        );
                        if port
                            .commit_ops(now_ms(), "separate audio stems", ops)
                            .is_ok()
                        {
                            refresh_undo_window(&ui, &port, true);
                            report_notice(&ui, &crate::tr!("已分离并新建 4 条 Stem 轨道"), false);
                        } else {
                            report_notice(&ui, &crate::tr!("Stem 分离结果提交失败"), true);
                        }
                    }
                    Err(msg) => report_notice(&ui, &msg, true),
                }
            });
        });
}
