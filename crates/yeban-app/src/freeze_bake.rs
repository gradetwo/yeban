//! 冻结烘焙：冻结轨的离线 PCM（T-FIX-2005088，冻结 S2）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use yeban_engine::snapshot::FrozenAudio;
use yeban_mcp::domain::render::{self, AdmMetadata, RenderRequest, SampleFormat};
use yeban_model::{AssetHash, AutomationTarget, EntityId, RoutingKind, YebanProjectV1};
use yeban_render::render::RenderOutput;

/// 冻结烘焙失败（控制线程的响亮原因；调用方按“某轨无烘焙、实时回退 live
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FreezeBakeError {
    /// 工程里没有这条轨。
    TrackNotFound {
        /// 目标轨身份。
        track: EntityId,
    },
    /// 目标轨没有冻结（烘焙只武装给已冻结的轨）。
    TrackNotFrozen {
        /// 目标轨身份。
        track: EntityId,
    },
    /// 主总线不可冻结（模型层守卫本应拦住；这里是第二道）。
    MasterBus {
        /// 目标轨身份。
        track: EntityId,
    },
    /// 冻结轨没有可闻内容（空轨 / 非源节点且不是有内容总线）。
    NoAudibleContent {
        /// 目标轨身份。
        track: EntityId,
    },
    /// 离线渲染拒绝（基线或烘焙），含 `render::build` 的逐字原因。
    RenderFailed {
        /// 目标轨身份。
        track: EntityId,
        /// `Fault` 的逐字文本。
        detail: String,
    },
    /// 产物不是立体声（烘焙恒为立体声）。
    UnexpectedChannels {
        /// 目标轨身份。
        track: EntityId,
        /// 产物实际声道数。
        channels: usize,
    },
    /// 自检失败：解码后负载的摘要 ≠ 产物 `master_digest`。
    DigestMismatch {
        /// 目标轨身份。
        track: EntityId,
        /// 产物 `master_digest`。
        expected: String,
        /// 解码后负载的实测摘要。
        actual: String,
    },
    /// ⭐ T-FIX-2005472 F-04：烘焙 WAV 落盘失败（响亮，不静默吞）。
    BakeWriteFailed {
        /// 目标轨身份。
        track: EntityId,
        /// 目标路径。
        path: PathBuf,
        /// I/O 原因。
        detail: String,
    },
}

impl std::fmt::Display for FreezeBakeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TrackNotFound { track } => {
                write!(formatter, "冻结烘焙：工程里没有音轨 {track}")
            }
            Self::TrackNotFrozen { track } => {
                write!(formatter, "冻结烘焙：音轨 {track} 没有冻结")
            }
            Self::MasterBus { track } => {
                write!(formatter, "冻结烘焙：主总线 {track} 不可冻结")
            }
            Self::NoAudibleContent { track } => {
                write!(formatter, "冻结烘焙：音轨 {track} 没有可闻内容")
            }
            Self::RenderFailed { track, detail } => {
                write!(formatter, "冻结烘焙：音轨 {track} 离线渲染失败：{detail}")
            }
            Self::UnexpectedChannels { track, channels } => {
                write!(
                    formatter,
                    "冻结烘焙：音轨 {track} 的产物不是立体声（{channels} 声道）"
                )
            }
            Self::DigestMismatch {
                track,
                expected,
                actual,
            } => {
                write!(
                    formatter,
                    "冻结烘焙：音轨 {track} 自检失败，产物摘要 {expected} ≠ 解码后摘要 {actual}"
                )
            }
            Self::BakeWriteFailed {
                track,
                path,
                detail,
            } => {
                write!(
                    formatter,
                    "冻结烘焙：音轨 {track} 的 WAV 落盘失败（{}）：{detail}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for FreezeBakeError {}

/// 一份烘焙 PCM（平面立体声）的位级摘要（十六进制）。
#[must_use]
pub fn frozen_audio_digest(audio: &FrozenAudio) -> String {
    hex_digest(&RenderOutput::digest_of_stereo(audio.left(), audio.right()))
}

/// 工程字节的摘要（烘焙缓存的键）。
#[must_use]
pub fn bake_cache_key(project: &YebanProjectV1) -> Option<String> {
    serde_json::to_vec(project)
        .ok()
        .map(|bytes| AssetHash::of_bytes(&bytes).as_str().to_owned())
}

/// 按轨粒度的烘焙缓存键：只对影响该冻结轨声学输出的状态（本轨、本轨引用片段、
#[must_use]
pub fn bake_cache_key_for_track(project: &YebanProjectV1, track_id: EntityId) -> Option<String> {
    let has_incoming = project
        .routing_graph
        .edges
        .values()
        .any(|edge| edge.destination_node == track_id);
    if has_incoming {
        return bake_cache_key(project);
    }
    let track = project.tracks.get(&track_id)?;
    let mut clips = std::collections::BTreeMap::new();
    for placement in track.clips.values() {
        if let Some(entry) = project.clip_pool.get(&placement.clip_id) {
            clips.insert(placement.clip_id, entry);
        }
    }
    let tuple = (
        track,
        &clips,
        project.bpm.to_bits(),
        &project.tempo_map,
        &project.time_signature,
        &project.audio_config,
        project.rng_seed,
        &project.embedded_samples,
    );
    serde_json::to_vec(&tuple)
        .ok()
        .map(|bytes| AssetHash::of_bytes(&bytes).as_str().to_owned())
}

/// 工程里已冻结的轨（除主总线外；`BTreeMap` 序 ⇒ 确定性）。
#[must_use]
pub fn frozen_tracks(project: &YebanProjectV1) -> Vec<EntityId> {
    project
        .tracks
        .values()
        .filter(|track| track.id != project.master_bus_track_id && track.is_frozen())
        .map(|track| track.id)
        .collect()
}

/// 烘焙一条冻结轨（见模块文档）。
pub fn bake_frozen_track(
    project: &YebanProjectV1,
    track_id: EntityId,
    project_path: &Path,
    now_ms: u64,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> Result<FrozenAudio, FreezeBakeError> {
    let track = project
        .tracks
        .get(&track_id)
        .ok_or(FreezeBakeError::TrackNotFound { track: track_id })?;
    if track_id == project.master_bus_track_id {
        return Err(FreezeBakeError::MasterBus { track: track_id });
    }
    if !track.is_frozen() {
        return Err(FreezeBakeError::TrackNotFrozen { track: track_id });
    }
    let basis_project = project_without_audition(project);
    let output_path = bake_output_path(track_id);
    let basis_request = bake_request(&basis_project, None, Some(output_path.clone()));
    // Dry-plan `frames` and `source_nodes` without synthesizing & discarding all other tracks!
    let basis = render::plan_basis(&basis_project, &basis_request).map_err(|fault| {
        FreezeBakeError::RenderFailed {
            track: track_id,
            detail: format!("基线规划失败：{fault:?}"),
        }
    })?;
    let source_nodes: BTreeSet<EntityId> = basis.source_nodes.iter().copied().collect();
    let kind = if source_nodes.contains(&track_id) {
        BakeKind::Source
    } else {
        match bus_bake_kind(project, track_id) {
            Some(kind) => kind,
            None => return Err(FreezeBakeError::NoAudibleContent { track: track_id }),
        }
    };
    let mut clone = project_without_audition(project);
    apply_isolation(&mut clone, track_id, &kind, &source_nodes);
    neutralize_track(&mut clone, track_id);
    neutralize_master(&mut clone);
    neutralize_downstream(&mut clone, track_id);
    normalize_outgoing_edges(&mut clone, track_id);
    let request = bake_request(&clone, Some(basis.frames), Some(output_path));
    let artifact =
        render::build(&clone, project_path, &request, now_ms, assets).map_err(|fault| {
            FreezeBakeError::RenderFailed {
                track: track_id,
                detail: format!("烘焙渲染失败：{fault:?}"),
            }
        })?;
    let bake_path = bake_output_path(track_id);
    if let Some(parent) = bake_path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| FreezeBakeError::BakeWriteFailed {
            track: track_id,
            path: bake_path.clone(),
            detail: err.to_string(),
        })?;
    }
    std::fs::write(&bake_path, &artifact.bytes).map_err(|err| {
        FreezeBakeError::BakeWriteFailed {
            track: track_id,
            path: bake_path.clone(),
            detail: err.to_string(),
        }
    })?;
    artifact_to_frozen_audio(&artifact, track_id)
}

/// 烘焙的隔离配方（与分轨 `StemKind` 同构）。
#[derive(Clone, Debug)]
enum BakeKind {
    /// 源节点配方：只留这一条源节点可闻。
    Source,
    /// 总线配方：只留喂入祖先的内容。
    Bus {
        /// 沿音频边反向可达（含自身）：喂入本总线的内容。
        ancestors: BTreeSet<EntityId>,
        /// 沿音频边正向可达（含自身）：本总线到主总线的通路。
        descendants: BTreeSet<EntityId>,
    },
}

/// ⭐ T-FIX-2005472 F-04：烘焙产物的 WAV 落点。
/// 放进按进程隔离的临时子目录（`yeban-frozen-bake-{pid}`），避免在共享 `/tmp` 上
/// 与先前由其它用户或 root 留下的只读目录撞名而 `Permission denied (os error 13)`。
#[must_use]
pub fn bake_output_path(track_id: EntityId) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-frozen-bake-{}", std::process::id()));
    dir.join(format!("{}.wav", track_id.to_canonical_string()))
}

/// 把工程里的**试听状态**复位成“全部可闻”，并摘掉**母带链上的插入**
fn project_without_audition(project: &YebanProjectV1) -> YebanProjectV1 {
    let mut clone = project.clone();
    for track in clone.tracks.values_mut() {
        track.mute = false;
        track.solo = false;
        track.solo_safe = false;
    }
    if let Some(master) = clone.tracks.get_mut(&clone.master_bus_track_id) {
        master.devices.clear();
    }
    clone
}

/// 一次烘焙 / 基线渲染请求（与分轨 `stem_render_request` 同一条口径：
fn bake_request(
    project: &YebanProjectV1,
    frames: Option<u64>,
    path: Option<PathBuf>,
) -> RenderRequest {
    RenderRequest {
        format_index: 0,
        sample_rate: project.sample_rate(),
        normalize: false,
        frames,
        duration_seconds_bits: None,
        target_lufs_bits: None,
        target_rms_db_bits: None,
        channels: 2,
        mastering_clipper_bits: None,
        mastering_limiter_bits: None,
        path,
        contributions: false,
        threads: None,
        threads_requested: None,
        sample_format: SampleFormat::Float32,
        sample_limits: render::SampleLimits::default(),
        start_tick: None,
        end_tick: None,
        section: None,
        adm: AdmMetadata::empty(),
        target_true_peak_db_bits: None,
        tolerance_lu_bits: None,
        max_passes: None,
        auto_headroom_peak_db_bits: None,
        auto_limiter: false,
        disable_corrections: false,
        tail_seconds_bits: None,
        pre_roll_seconds_bits: None,
        automation_detail: render::AutomationDetail::Summary,
    }
}

/// 判定一条轨是不是**可烘焙的总线轨**（与分轨 `bus_stem_kind` 同一条判据）：
fn bus_bake_kind(project: &YebanProjectV1, track_id: EntityId) -> Option<BakeKind> {
    if !project.routing_graph.nodes.contains(&track_id) {
        return None;
    }
    let edges = project.routing_graph.audio_edges();
    if !edges
        .iter()
        .any(|&(_, destination)| destination == track_id)
    {
        return None;
    }
    let ancestors = yeban_model::RoutingGraph::reachable_reverse(&edges, track_id);
    let descendants = yeban_model::RoutingGraph::reachable_forward(&edges, track_id);
    if !descendants.contains(&project.master_bus_track_id) {
        return None;
    }
    let has_content = ancestors.iter().any(|node| {
        project
            .tracks
            .get(node)
            .is_some_and(|track| !track.clips.is_empty() || track.sampler.is_some())
    });
    if !has_content {
        return None;
    }
    Some(BakeKind::Bus {
        ancestors,
        descendants,
    })
}

/// **总线源节点**集（与分轨 `bus_source_nodes` 同一条判据）：有音频入边、
fn content_bus_nodes(project: &YebanProjectV1) -> BTreeSet<EntityId> {
    let edges = project.routing_graph.audio_edges();
    let reach_master =
        yeban_model::RoutingGraph::reachable_reverse(&edges, project.master_bus_track_id);
    project
        .routing_graph
        .nodes
        .iter()
        .copied()
        .filter(|node| {
            *node != project.master_bus_track_id
                && reach_master.contains(node)
                && edges.iter().any(|&(_, destination)| destination == *node)
                && project
                    .tracks
                    .get(node)
                    .is_some_and(|track| !track.clips.is_empty())
        })
        .collect()
}

/// 隔离：在克隆工程上只留冻结轨的信号（分轨同一条手法）。
fn apply_isolation(
    clone: &mut YebanProjectV1,
    track_id: EntityId,
    kind: &BakeKind,
    source_nodes: &BTreeSet<EntityId>,
) {
    match kind {
        BakeKind::Source => {
            for &node in source_nodes {
                if node == track_id {
                    continue;
                }
                if let Some(track) = clone.tracks.get_mut(&node) {
                    track.mute = true;
                }
            }
            clone
                .routing_graph
                .edges
                .retain(|_, edge| edge.kind != RoutingKind::SendToAux);
        }
        BakeKind::Bus {
            ancestors,
            descendants,
        } => {
            for &node in source_nodes {
                if ancestors.contains(&node) {
                    continue;
                }
                if let Some(track) = clone.tracks.get_mut(&node) {
                    track.mute = true;
                }
            }
            for &node in &content_bus_nodes(clone) {
                if ancestors.contains(&node) {
                    continue;
                }
                if let Some(track) = clone.tracks.get_mut(&node) {
                    track.clips.clear();
                    track.sampler = None;
                }
            }
            let flow: BTreeSet<EntityId> = ancestors.union(descendants).copied().collect();
            clone.routing_graph.edges.retain(|_, edge| {
                if edge.kind == RoutingKind::Sidechain {
                    return true;
                }
                let (source, destination) = (edge.source_node, edge.destination_node);
                if !flow.contains(&source) || !flow.contains(&destination) {
                    return false;
                }
                !(ancestors.contains(&source)
                    && descendants.contains(&destination)
                    && source != track_id
                    && destination != track_id)
            });
        }
    }
}

/// 中和一条轨的推子 / 声相 / 相位 / 试听状态，并删其音量 / 声相泳道。
fn neutralize_track(clone: &mut YebanProjectV1, track_id: EntityId) {
    let track = some_or_return!(clone.tracks.get_mut(&track_id));
    track.volume_db = 0.0;
    track.pan = 0.0;
    track.mute = false;
    track.solo = false;
    track.delay_samples = None;
    track.invert_polarity = None;
    track.automation_lanes.retain(|target, _| {
        !matches!(
            target,
            AutomationTarget::TrackVolume { track_id: id }
            | AutomationTarget::TrackPan { track_id: id }
            if *id == track_id
        )
    });
}

/// 中和主总线：器件清空（限幅器随之关闭）、推子 / 声相归零、不静音、延时 /
fn neutralize_master(clone: &mut YebanProjectV1) {
    let master = clone.master_bus_track_id;
    let track = some_or_return!(clone.tracks.get_mut(&master));
    track.devices.clear();
    track.volume_db = 0.0;
    track.pan = 0.0;
    track.mute = false;
    track.solo = false;
    track.delay_samples = None;
    track.invert_polarity = None;
    track.automation_lanes.retain(|target, _| {
        !matches!(
            target,
            AutomationTarget::TrackVolume { track_id: id }
            | AutomationTarget::TrackPan { track_id: id }
            if *id == master
        )
    });
}

/// 中和下游节点（冻结轨沿音频边正向可达、除自身与主总线外）：同一套推子 /
fn neutralize_downstream(clone: &mut YebanProjectV1, track_id: EntityId) {
    let edges = clone.routing_graph.audio_edges();
    let downstream = yeban_model::RoutingGraph::reachable_forward(&edges, track_id);
    for node in downstream {
        if node == track_id || node == clone.master_bus_track_id {
            continue;
        }
        let track = some_or_continue!(clone.tracks.get_mut(&node));
        track.volume_db = 0.0;
        track.pan = 0.0;
        track.mute = false;
        track.solo = false;
        track.delay_samples = None;
        track.invert_polarity = None;
        track.devices.clear();
        track.clips.clear();
        track.sampler = None;
        track.automation_lanes.retain(|target, _| {
            !matches!(
                target,
                AutomationTarget::TrackVolume { track_id: id }
                | AutomationTarget::TrackPan { track_id: id }
                if *id == node
            )
        });
    }
}

/// 归一化出边：冻结轨与下游节点的发送边删除（发送实时现算），直达边增益
fn normalize_outgoing_edges(clone: &mut YebanProjectV1, track_id: EntityId) {
    let edges = clone.routing_graph.audio_edges();
    let downstream = yeban_model::RoutingGraph::reachable_forward(&edges, track_id);
    let mut deleted_send_edges: BTreeSet<EntityId> = BTreeSet::new();
    clone.routing_graph.edges.retain(|_, edge| {
        if edge.kind == RoutingKind::SendToAux
            && (edge.source_node == track_id || downstream.contains(&edge.source_node))
        {
            deleted_send_edges.insert(edge.id);
            return false;
        }
        if edge.kind != RoutingKind::Sidechain
            && (edge.source_node == track_id || downstream.contains(&edge.source_node))
        {
            edge.gain_db = None;
        }
        true
    });
    if deleted_send_edges.is_empty() {
        return;
    }
    for track in clone.tracks.values_mut() {
        track.automation_lanes.retain(|target, _| {
            !matches!(
                target,
                AutomationTarget::SendGain { edge_id, .. }
                if deleted_send_edges.contains(edge_id)
            )
        });
    }
}

/// 从烘焙产物解出 WAV 负载 → 自检摘要 → 装成立体声 [`FrozenAudio`]。
fn artifact_to_frozen_audio(
    artifact: &render::RenderArtifact,
    track_id: EntityId,
) -> Result<FrozenAudio, FreezeBakeError> {
    if artifact.channels != 2 {
        return Err(FreezeBakeError::UnexpectedChannels {
            track: track_id,
            channels: artifact.channels,
        });
    }
    let end = artifact
        .header_bytes
        .checked_add(artifact.payload_bytes)
        .ok_or(FreezeBakeError::RenderFailed {
            track: track_id,
            detail: "烘焙产物头 + 负载溢出".to_owned(),
        })?;
    let payload =
        artifact
            .bytes
            .get(artifact.header_bytes..end)
            .ok_or(FreezeBakeError::RenderFailed {
                track: track_id,
                detail: format!(
                    "烘焙产物负载越界：头 {} + 负载 {} > 总字节 {}",
                    artifact.header_bytes,
                    artifact.payload_bytes,
                    artifact.bytes.len()
                ),
            })?;
    let samples: Vec<f32> = payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect();
    if !payload.len().is_multiple_of(4) || samples.len() != artifact.frames as usize * 2 {
        return Err(FreezeBakeError::RenderFailed {
            track: track_id,
            detail: format!(
                "烘焙产物负载长度 {} 与帧数 {} × 声道 2 不符",
                payload.len(),
                artifact.frames
            ),
        });
    }
    let actual = hex_digest(&RenderOutput::digest_of(&samples));
    if actual != artifact.master_digest {
        return Err(FreezeBakeError::DigestMismatch {
            track: track_id,
            expected: artifact.master_digest.clone(),
            actual,
        });
    }
    let mut left = Vec::with_capacity(artifact.frames as usize);
    let mut right = Vec::with_capacity(artifact.frames as usize);
    for pair in samples.as_chunks::<2>().0 {
        left.push(pair[0]);
        right.push(pair[1]);
    }
    FrozenAudio::new(
        Arc::from(left.into_boxed_slice()),
        Arc::from(right.into_boxed_slice()),
        artifact.sample_rate,
    )
    .map_err(|error| FreezeBakeError::RenderFailed {
        track: track_id,
        detail: format!("烘焙 PCM 装配失败：{error}"),
    })
}

/// 32 字节摘要 → 小写十六进制。
fn hex_digest(digest: &[u8; 32]) -> String {
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_cache_key_tracks_seed_and_embedded_samples_but_not_unrelated_metadata() {
        let mut project = yeban_model::samples::filled_project();
        let track_id = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .expect("filled project 至少一条非主总线轨")
            .id;
        let base = bake_cache_key_for_track(&project, track_id).expect("逐轨缓存键");

        project.rng_seed = project.rng_seed.wrapping_add(1);
        assert_ne!(
            bake_cache_key_for_track(&project, track_id).as_deref(),
            Some(base.as_str()),
            "改 rng_seed 必须使逐轨烘焙缓存键变化"
        );
        project.rng_seed = yeban_model::project::DEFAULT_RNG_SEED;
        assert_eq!(
            bake_cache_key_for_track(&project, track_id).as_deref(),
            Some(base.as_str())
        );

        let old_sample = project
            .embedded_samples
            .insert("samples/embedded.sfz".to_owned(), "a".repeat(64));
        assert_eq!(old_sample, None);
        assert_ne!(
            bake_cache_key_for_track(&project, track_id).as_deref(),
            Some(base.as_str()),
            "改 embedded_samples 必须使逐轨烘焙缓存键变化"
        );
        project.embedded_samples.clear();
        assert_eq!(
            bake_cache_key_for_track(&project, track_id).as_deref(),
            Some(base.as_str())
        );

        project.title.push_str(" unrelated");
        project.metadata.tags.push("unrelated".to_owned());
        assert_eq!(
            bake_cache_key_for_track(&project, track_id).as_deref(),
            Some(base.as_str()),
            "与轨声学输出无关的顶层字段不应使逐轨缓存键失效"
        );
    }
}
