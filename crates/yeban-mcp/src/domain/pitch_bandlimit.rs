//! 向上移调带限（Nyquist 钳位/近静音）warnings 的 MCP 侧拼装与 clip 资产分析。
//!
//! 频谱判据与 onset 淡入常量统一复用 `yeban_render::pitch_bandlimit`（唯一定义）；
//! 本模块只负责：从 CAS 资产解码/重采样估计 clip 源能量损失、把 clip/SFZ 读数
//! 拼成 `pitchExceedsNyquist` warning，供 `edit_notes` 与 `render_master` 共用。

use std::collections::BTreeSet;

use serde_json::Value;
use yeban_decode::{DecodeOptions, resample_interleaved};
use yeban_model::{ClipContent, EntityId, Op, YebanProjectV1};
use yeban_render::engine_source::SfzBandlimitFinding;
pub(crate) use yeban_render::pitch_bandlimit::{
    BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD, attenuated_energy_fraction, pitch_ratio_from_cents,
};

use super::Domain;

/// 拼装 `data.warnings[]` 中统一形状的 `pitchExceedsNyquist` 告警（无发现返回 `None`）。
#[must_use]
pub(crate) fn nyquist_warning_from_findings(
    findings: Vec<Value>,
    sample_rate: u32,
) -> Option<Value> {
    if findings.is_empty() {
        return None;
    }
    let count = findings.len();
    let examples: Vec<Value> = findings.into_iter().take(3).collect();
    Some(serde_json::json!({
        "code": "pitchExceedsNyquist",
        "severity": "warning",
        "blocking": false,
        "count": count,
        "sampleRate": sample_rate,
        "nyquistHz": f64::from(sample_rate) * 0.5,
        "examples": examples,
        "hint": "音符基频（含弯音/滑音）超过奈奎斯特，或音频片段上移调/SFZ 高音触发后源频谱超过移调后的带限截止（能量会被带限钳位/衰减甚至近静音）；降低音高/移调量或改用更低频的源素材",
    }))
}

/// clip 向上移调的带限 finding 条目。
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn clip_finding(
    track_id: Option<EntityId>,
    clip_id: EntityId,
    placement_id: Option<EntityId>,
    pitch_shift_cents: f32,
    pitch_ratio: f32,
    attenuated_fraction: f64,
    cutoff_hz: f64,
    sample_rate: u32,
) -> Value {
    let mut finding = serde_json::json!({
        "surface": "clip",
        "clipId": clip_id.to_canonical_string(),
        "pitchShiftCents": round2(f64::from(pitch_shift_cents)),
        "pitchRatio": round4(f64::from(pitch_ratio)),
        "cutoffHz": round2(cutoff_hz),
        "attenuatedEnergyFraction": round3(attenuated_fraction),
        "sampleRate": sample_rate,
    });
    if let Some(track_id) = track_id {
        finding["trackId"] = Value::from(track_id.to_canonical_string());
    }
    if let Some(placement_id) = placement_id {
        finding["placementId"] = Value::from(placement_id.to_canonical_string());
    }
    finding
}

/// SFZ 高音触发的带限 finding 条目。
#[must_use]
pub(crate) fn sfz_finding(track_id: EntityId, finding: &SfzBandlimitFinding) -> Value {
    serde_json::json!({
        "surface": "sfz",
        "trackId": track_id.to_canonical_string(),
        "triggeredPitch": finding.note,
        "note": finding.note,
        "pitchRatio": round4(f64::from(finding.pitch_ratio)),
        "sample": finding.sample_path,
        "sourceSampleRate": round2(f64::from(finding.sample_hz)),
        "cutoffHz": round2(f64::from(finding.cutoff_hz)),
        "attenuatedEnergyFraction": round3(finding.attenuated_energy_fraction),
    })
}

/// `yeban_edit_notes` 中 `setClipAudioExtras` 改 `pitchShiftCents` 的规划期告警：
/// 只对本次被向上移调（>0）且带限会钳掉主要能量的 clip 告警，正常低频素材不误报。
#[must_use]
pub(crate) fn clip_pitch_bandlimit_warnings(
    domain: &Domain,
    project: &YebanProjectV1,
    ops: &[Op],
    sample_rate: u32,
) -> Vec<Value> {
    let mut touched: Vec<(EntityId, f32)> = Vec::new();
    collect_upward_clip_ops(ops, &mut touched);
    let mut seen = BTreeSet::new();
    let mut findings = Vec::new();
    for (clip_id, cents) in touched {
        if !seen.insert(clip_id) {
            continue;
        }
        let ratio = pitch_ratio_from_cents(cents);
        if cents <= 0.0 || ratio <= 1.02 {
            continue;
        }
        let Some(entry) = project.clip_pool.get(&clip_id) else {
            continue;
        };
        let ClipContent::Audio { asset, .. } = &entry.content else {
            continue;
        };
        let Some(bytes) = domain.asset(asset) else {
            continue;
        };
        let Some(fraction) = analyze_asset_bandlimit(bytes, sample_rate, 1.0 / ratio) else {
            continue;
        };
        if fraction < BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD {
            continue;
        }
        let (track_id, placement_id) = first_clip_placement(project, clip_id);
        findings.push(clip_finding(
            track_id,
            clip_id,
            placement_id,
            cents,
            ratio,
            fraction,
            f64::from(sample_rate) * 0.5 * f64::from(1.0 / ratio),
            sample_rate,
        ));
    }
    nyquist_warning_from_findings(findings, sample_rate)
        .into_iter()
        .collect()
}

fn collect_upward_clip_ops(ops: &[Op], out: &mut Vec<(EntityId, f32)>) {
    for op in ops {
        match op {
            Op::Batch { ops, .. } => collect_upward_clip_ops(ops, out),
            Op::SetClipAudioTransform {
                clip_id,
                new_pitch_shift_cents,
                ..
            } if *new_pitch_shift_cents > 0.0 => {
                out.push((*clip_id, *new_pitch_shift_cents));
            }
            _ => {}
        }
    }
}

fn first_clip_placement(
    project: &YebanProjectV1,
    clip_id: EntityId,
) -> (Option<EntityId>, Option<EntityId>) {
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            if placement.clip_id == clip_id {
                return (Some(*track_id), Some(placement.id));
            }
        }
    }
    (None, None)
}

/// 从原始资产字节解码（裁剪编码器延迟、必要时重采样到目标采样率）后估计带限能量占比。
fn analyze_asset_bandlimit(bytes: &[u8], target_rate: u32, cutoff_fraction: f32) -> Option<f64> {
    let decoded = yeban_decode::decode_bytes(bytes, &DecodeOptions::default()).ok()?;
    let channels = usize::from(decoded.channels().max(1));
    let source_rate = decoded.sample_rate();
    let total_frames = decoded.frame_count();
    let (from, to) = decoded.encoder_trim_span().unwrap_or((0, total_frames));
    let from = usize::try_from(from).ok()?;
    let to = usize::try_from(to)
        .ok()?
        .min(decoded.samples().len() / channels);
    let lo = from.saturating_mul(channels).min(decoded.samples().len());
    let hi = to.saturating_mul(channels).min(decoded.samples().len());
    let trimmed = decoded.samples().get(lo..hi)?;
    if source_rate == target_rate {
        return Some(attenuated_energy_fraction(
            trimmed,
            channels,
            cutoff_fraction,
        ));
    }
    let converted =
        resample_interleaved(trimmed, decoded.channels(), source_rate, target_rate).ok()?;
    Some(attenuated_energy_fraction(
        &converted,
        channels,
        cutoff_fraction,
    ))
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}
fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}
fn round4(value: f64) -> f64 {
    (value * 10000.0).round() / 10000.0
}

#[cfg(test)]
mod tests {
    use super::clip_pitch_bandlimit_warnings;
    use crate::domain::Domain;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use yeban_model::project::{
        ClipContent, ClipPlacement, ClipPoolEntry, RoutingEdge, RoutingKind,
    };
    use yeban_model::{AssetHash, EntityId, Op, TrackKind, TrackV3};

    fn sine_wav(freq_hz: f32, frames: usize) -> Vec<u8> {
        let sample_rate = 48_000u32;
        let mut bytes = Vec::new();
        let data_len = (frames * 2) as u32;
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let sample =
                0.7 * (std::f32::consts::TAU * freq_hz * i as f32 / sample_rate as f32).sin();
            bytes.extend_from_slice(&((sample * f32::from(i16::MAX)) as i16).to_le_bytes());
        }
        bytes
    }

    fn planning_warning(freq_hz: f32, cents: f32) -> Option<serde_json::Value> {
        let bytes = sine_wav(freq_hz, 48_000);
        let asset = AssetHash::of_bytes(&bytes);
        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::Audio {
                    asset: asset.clone(),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Clip".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 480,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        for node in [track_id, project.master_bus_track_id] {
            if !project.routing_graph.nodes.contains(&node) {
                project.routing_graph.nodes.push(node);
            }
        }
        project.routing_graph.sort_nodes();
        let edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: project.master_bus_track_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let mut domain = Domain::new();
        let mut assets: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
        assets.insert(asset, bytes);
        domain
            .open_in_memory_with_assets(
                PathBuf::from("/tmp/pitch-bandlimit-plan.yeban"),
                project.clone(),
                false,
                assets,
            )
            .expect("open project");
        let op = Op::SetClipAudioTransform {
            clip_id,
            old_stretch_ratio: 1.0,
            old_pitch_shift_cents: 0.0,
            new_stretch_ratio: 1.0,
            new_pitch_shift_cents: cents,
        };
        clip_pitch_bandlimit_warnings(&domain, &project, &[op], 48_000)
            .into_iter()
            .find(|warning| warning["code"] == "pitchExceedsNyquist")
    }

    #[test]
    fn edit_notes_planning_warns_for_bandlimited_clip_pitch_only() {
        let warning = planning_warning(15_000.0, 1200.0).expect("15 kHz +1200 planning warning");
        let examples = warning["examples"].as_array().expect("examples");
        assert!(examples.iter().any(|example| {
            example["surface"] == "clip"
                && example["pitchRatio"] == 2.0
                && example["attenuatedEnergyFraction"]
                    .as_f64()
                    .is_some_and(|fraction| fraction >= 0.5)
        }));
        assert!(
            planning_warning(1_000.0, 1200.0).is_none(),
            "normal 1 kHz +1200 must not warn during planning"
        );
    }
}
