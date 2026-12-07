//! 冻结烘焙：冻结轨的离线 PCM（T-FIX-2005088，冻结 S2）。
//!
//! ## 烘焙定义
//!
//! 烘焙是冻结轨**后插入、预推子、预声相、预相位、预发送**的立体声信号
//! （单声道源则 `L == R`），即实时 [`track_scratch`](yeban_engine::rt)
//! 在“参数增益”那一级的等价物。实时侧冻结轨的声源改读烘焙 PCM（按绝对帧
//! 切片）、跳过插入链，参数增益 / 电平 / PDC / 相位 / 声相 / 发送仍走同一
//! 条 live 下游 —— 因此烘焙里**不能**含推子、声相、相位、发送与主总线链，
//! 否则实时会算两遍。
//!
//! ## 复用，不另造平行渲染器
//!
//! 唯一渲染入口是 [`yeban_mcp::domain::render::build`]（离线渲染唯一入口，
//! 分轨导出也调它）；隔离配方复用分轨导出
//! [`stems::export`](yeban_mcp::domain::stems) 的同一条手法：基线渲染拿
//! 源节点集 → 在克隆工程上静音其余源节点 → 同一份
//! 32-bit Float / 不归一化 / 钉死帧数的请求。`stems` 的隔离辅助函数是私
//! 有的，这里只镜像其中**纯图论**的三小段（音频边、双向可达、总线判定），
//! 不复制任何渲染逻辑。
//!
//! ## 中和清单（克隆工程上）
//!
//! * 冻结轨自身：`volume_db = 0`、`pan = 0`、`mute = false`、`solo = false`、
//!   `delay_samples = None`、`invert_polarity = None`；删其
//!   `TrackVolume` / `TrackPan` 泳道（静态值归零后泳道还会把它再动画起来）。
//! * 主总线：`devices` 清空（限幅器由设备 `limiter_*` 参数派生，清设备即
//!   关限幅器，模型层没有独立的限幅器开关）、`volume_db = 0`、`pan = 0`、
//!   不静音、`delay_samples = None`、`invert_polarity = None`。
//! * 下游节点（冻结轨沿音频边正向可达、除主总线外）：与冻结轨同一套中和，
//!   另加 `devices` 清空、`clips` 清空、`sampler = None` —— 实时侧烘焙流
//!   经这些节点时它们的器件 / 音量 / 自有内容仍会 live 施加，烘焙里含了就
//!   是两遍。
//! * 发送边：删冻结轨与全部下游节点的 `SendToAux` 边（发送实时现算）；源
//!   配方下删**全部**发送边（除冻结轨外没有节点该出声）；总线配方下保留祖
//!   先之间的发送（含发入冻结节点的发送——那是它的输入）。
//! * 直达边增益：冻结轨与下游节点的出边 `gain_db` 归一（实时侧同一条边还
//!   会再乘一次）；祖先边的增益保留（它是烘焙输入信号的一部分，实时侧冻
//!   结节点不收 live 输入，见 `route_panned`）。
//!
//! ## 自检
//!
//! 从产物解出 WAV 负载（`header_bytes` / `payload_bytes` 之后），
//! `RenderOutput::digest_of(解码后)` 必须等于
//! [`RenderArtifact::master_digest`](yeban_mcp::domain::render::RenderArtifact::master_digest)
//! —— 两者同源（`f32` 主样本的 SHA-256），不等即响亮失败，绝不把可疑
//! 字节喂给引擎。
//!
//! ## 资产来源（开放问题 1 的答案）
//!
//! 烘焙要的原始资产字节走 [`AudioAssetSource`](crate::audio_inject::AudioAssetSource)
//!（`AssetHash ⇒ 会话 CAS 池里的字节`，即 [`UndoPort::asset_bytes`](crate::undo::UndoPort::asset_bytes)
//! 背后那一份）；调用方（[`EngineHost`](crate::engine_host::EngineHost)）按工程
//! `clip_pool` 里全部 `ClipContent::Audio` 的哈希收集成
//! `BTreeMap<AssetHash, Vec<u8>>`，它已实现
//! [`AssetStore`](yeban_mcp::domain::render::AssetStore)。没有接来源时传空表
//! —— 与分轨同一条口径：缺资产的摆放登记 + 静音，不静默失败。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use yeban_engine::snapshot::FrozenAudio;
use yeban_mcp::domain::render::{self, AdmMetadata, RenderRequest, SampleFormat};
use yeban_model::{AssetHash, AutomationTarget, EntityId, RoutingKind, YebanProjectV1};
use yeban_render::render::RenderOutput;

/// 冻结烘焙失败（控制线程的响亮原因；调用方按“某轨无烘焙、实时回退 live
/// 源”处理，绝不把整轨静默）。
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
///
/// 口径与 [`RenderArtifact::master_digest`](yeban_mcp::domain::render::RenderArtifact::master_digest)
/// 相同：交错 `f32` 的 IEEE-754 位型小端字节流做 SHA-256。
#[must_use]
pub fn frozen_audio_digest(audio: &FrozenAudio) -> String {
    let mut interleaved = Vec::with_capacity(audio.frames().saturating_mul(2));
    for (left, right) in audio.left().iter().zip(audio.right().iter()) {
        interleaved.push(*left);
        interleaved.push(*right);
    }
    hex_digest(&RenderOutput::digest_of(&interleaved))
}

/// 工程字节的摘要（烘焙缓存的键）。
///
/// 冻结轨内容不可编辑（模型层守卫），而烘焙输入 = 整份工程（含祖先轨与
/// 路由图）⇒ 同一份工程字节必得同一份烘焙（`render::build` 确定性，
/// 判据 `frozen_bake_matches_stem_render` 的确定性一臂钉住它）。序列化
/// 失败时返回 `None`（调用方不缓存、每次重烘）。
#[must_use]
pub fn bake_cache_key(project: &YebanProjectV1) -> Option<String> {
    serde_json::to_vec(project)
        .ok()
        .map(|bytes| AssetHash::of_bytes(&bytes).as_str().to_owned())
}

/// 按轨粒度的烘焙缓存键：只对影响该冻结轨声学输出的状态（本轨、本轨引用片段、
/// 速度/拍号/音频配置）做序列化摘要；若该轨存在入边（总线或侧链目标）则保守回退整工程键。
///
/// 避免编辑任意其他无关音轨时导致所有已冻结轨被全部失效并在心跳里同步重烘焙。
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
///
/// # Errors
///
/// - [`FreezeBakeError::TrackNotFound`] / [`FreezeBakeError::TrackNotFrozen`] /
///   [`FreezeBakeError::MasterBus`] / [`FreezeBakeError::NoAudibleContent`]：
///   前置分类失败；
/// - [`FreezeBakeError::RenderFailed`]：基线或烘焙渲染被拒；
/// - [`FreezeBakeError::UnexpectedChannels`] / [`FreezeBakeError::DigestMismatch`]：
///   产物自检失败。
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
    // 1. 基线渲染（与分轨同一条）：全工程可闻（试听状态已复位），帧数由
    //    时间轴推导 —— ⛔ 不自己算“工程有多长”，那条公式只有 `build` 一处实现。
    //    产物只取 `source_nodes`（探针的源节点集）与 `frames`（钉死帧数）。
    let basis_project = project_without_audition(project);
    let output_path = bake_output_path(track_id);
    let basis_request = bake_request(&basis_project, None, Some(output_path.clone()));
    let basis = render::build(&basis_project, project_path, &basis_request, now_ms, assets)
        .map_err(|fault| FreezeBakeError::RenderFailed {
            track: track_id,
            detail: format!("基线渲染失败：{fault:?}"),
        })?;
    let source_nodes: BTreeSet<EntityId> = basis.source_nodes.iter().copied().collect();
    // 2. 分类（与分轨同一条优先级）：源节点 ⇒ 源配方；否则有内容总线 ⇒
    //    总线配方；否则没有可闻内容 ⇒ 不烘焙（实时回退 live 源，本来就是静音）。
    let kind = if source_nodes.contains(&track_id) {
        BakeKind::Source
    } else {
        match bus_bake_kind(project, track_id) {
            Some(kind) => kind,
            None => return Err(FreezeBakeError::NoAudibleContent { track: track_id }),
        }
    };
    // 3. 烘焙克隆：隔离 + 中和（见模块文档）。
    let mut clone = project_without_audition(project);
    apply_isolation(&mut clone, track_id, &kind, &source_nodes);
    neutralize_track(&mut clone, track_id);
    neutralize_master(&mut clone);
    neutralize_downstream(&mut clone, track_id);
    normalize_outgoing_edges(&mut clone, track_id);
    // 4. 烘焙渲染：帧数钉死基线帧数（与分轨同一条批次对齐）。
    let request = bake_request(&clone, Some(basis.frames), Some(output_path));
    let artifact =
        render::build(&clone, project_path, &request, now_ms, assets).map_err(|fault| {
            FreezeBakeError::RenderFailed {
                track: track_id,
                detail: format!("烘焙渲染失败：{fault:?}"),
            }
        })?;
    // 5. ⭐ T-FIX-2005472 F-04：把完整 WAV 产物（头 + 32-bit Float 负载）
    //    真正写到磁盘；路径由 `bake_output_path` 给出，重复烘焙同名覆盖。
    //    落盘失败响亮报错（BakeWriteFailed），不做静默回退。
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
    // 6. 解负载 + 自检 + 装成立体声烘焙。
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
///
/// 修前 `build` 只返回内存产物、`path` 只过护栏 ⇒ ARCH §10.3 承诺的
/// "单个 32-bit Float 广播级 WAV 音频文件"从不写盘。现在 [`bake_frozen_track`]
/// 在自检通过后把产物字节（完整 WAV：头 + 32-bit Float 负载）写到这个路径，
/// 落盘失败响亮报错（[`FreezeBakeError::BakeWriteFailed`]），绝不静默丢弃。
#[must_use]
pub fn bake_output_path(track_id: EntityId) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-frozen-bake-{}.wav",
        track_id.to_canonical_string()
    ))
}

/// 把工程里的**试听状态**复位成“全部可闻”，并摘掉**母带链上的插入**
/// （与分轨 `project_without_audition` 逐字同一条口径：分轨是轨后输出，
/// 不是总线快照；烘焙同样不是总线快照）。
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
/// 32-bit Float、不归一化、帧数钉死、逐轨不同落点）。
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
        mastering_clipper_bits: None,
        path,
        contributions: false,
        threads: None,
        sample_format: SampleFormat::Float32,
        sample_limits: render::SampleLimits::default(),
        start_tick: None,
        end_tick: None,
        adm: AdmMetadata::empty(),
    }
}

/// 非侧链音频边（与分轨 `audio_edges` 同一条过滤：侧链不载音频）。
fn audio_edges(project: &YebanProjectV1) -> Vec<(EntityId, EntityId)> {
    project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind != RoutingKind::Sidechain)
        .map(|edge| (edge.source_node, edge.destination_node))
        .collect()
}

/// 沿音频边**反向**可达的节点集（含起点自身；与分轨 `reachable_reverse` 同式）。
fn reachable_reverse(edges: &[(EntityId, EntityId)], start: EntityId) -> BTreeSet<EntityId> {
    let mut seen = BTreeSet::from([start]);
    let mut frontier = vec![start];
    while let Some(node) = frontier.pop() {
        for &(source, destination) in edges {
            if destination == node && seen.insert(source) {
                frontier.push(source);
            }
        }
    }
    seen
}

/// 沿音频边**正向**可达的节点集（含起点自身；与分轨 `reachable_forward` 同式）。
fn reachable_forward(edges: &[(EntityId, EntityId)], start: EntityId) -> BTreeSet<EntityId> {
    let mut seen = BTreeSet::from([start]);
    let mut frontier = vec![start];
    while let Some(node) = frontier.pop() {
        for &(source, destination) in edges {
            if source == node && seen.insert(destination) {
                frontier.push(destination);
            }
        }
    }
    seen
}

/// 判定一条轨是不是**可烘焙的总线轨**（与分轨 `bus_stem_kind` 同一条判据）：
/// 在路由图里、有音频入边、能沿音频边到达主总线、且祖先集（含自身）里至少
/// 一个节点自带内容（片段或采样器）。上游全空的总线输出恒为静音 ⇒ `None`。
fn bus_bake_kind(project: &YebanProjectV1, track_id: EntityId) -> Option<BakeKind> {
    if !project.routing_graph.nodes.contains(&track_id) {
        return None;
    }
    let edges = audio_edges(project);
    if !edges
        .iter()
        .any(|&(_, destination)| destination == track_id)
    {
        return None;
    }
    let ancestors = reachable_reverse(&edges, track_id);
    let descendants = reachable_forward(&edges, track_id);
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
/// 能到达主总线、且自带片段的节点。这类节点的自有内容在隔离时不能只靠
/// `mute` 处理：`mute` 会把它的输出级一并归零、连**路过**它的目标信号也
/// 消掉；正确做法是只摘掉它自己的片段 / 采样器、保留总线通路。
fn content_bus_nodes(project: &YebanProjectV1) -> BTreeSet<EntityId> {
    let edges = audio_edges(project);
    let reach_master = reachable_reverse(&edges, project.master_bus_track_id);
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
            // 只留这一条源节点可闻：其余源节点**在克隆上**静音。
            // 总线与 master 不动 —— 它们是这一条信号的通路，静音它们会连目标一起消掉。
            // 全部发送边删除（见 `normalize_outgoing_edges` 的配套处理：发送实时现算）。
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
            // ⭐ 总线隔离（与分轨线 G ⑪ 同式）：只留**喂入祖先**的内容，其余一律摘除，
            // 再取主总线输出 —— 主总线上剩下的就只有这条总线的贡献。
            for &node in source_nodes {
                if ancestors.contains(&node) {
                    continue;
                }
                if let Some(track) = clone.tracks.get_mut(&node) {
                    track.mute = true;
                }
            }
            // 祖先之外的总线源节点：只摘它自己的片段 / 采样器、**不**静音。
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
                // 旁路边：祖先 → 后代、两端都不是本总线 ⇒ 不流经本总线。
                !(ancestors.contains(&source)
                    && descendants.contains(&destination)
                    && source != track_id
                    && destination != track_id)
            });
        }
    }
}

/// 中和一条轨的推子 / 声相 / 相位 / 试听状态，并删其音量 / 声相泳道。
///
/// 器件链**保留**（烘焙是后插入：冻结轨自己的器件声在烘焙里）；片段与采样
/// 器保留（那是声源）。
fn neutralize_track(clone: &mut YebanProjectV1, track_id: EntityId) {
    let Some(track) = clone.tracks.get_mut(&track_id) else {
        return;
    };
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
/// 极性归零。`project_without_audition` 已清 devices 与试听状态，这里补
/// 上推子 / 声相 / 延时 / 极性。
fn neutralize_master(clone: &mut YebanProjectV1) {
    let master = clone.master_bus_track_id;
    let Some(track) = clone.tracks.get_mut(&master) else {
        return;
    };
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
/// 声相 / 相位中和，另加器件清空、片段 / 采样器摘除（实时侧烘焙流经它们时
/// 这些仍会 live 施加，烘焙里含了就是两遍）。
fn neutralize_downstream(clone: &mut YebanProjectV1, track_id: EntityId) {
    let edges = audio_edges(clone);
    let downstream = reachable_forward(&edges, track_id);
    for node in downstream {
        if node == track_id || node == clone.master_bus_track_id {
            continue;
        }
        let Some(track) = clone.tracks.get_mut(&node) else {
            continue;
        };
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
/// 归一（实时侧同一条边还会再乘一次）；祖先边原样保留（那是烘焙的输入）。
///
/// 同时删掉指向已删发送边的 `SendGain` 泳道（边没了，泳道就是悬空引用）。
fn normalize_outgoing_edges(clone: &mut YebanProjectV1, track_id: EntityId) {
    let edges = audio_edges(clone);
    let downstream = reachable_forward(&edges, track_id);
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
