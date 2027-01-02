//! `yeban_query_engine_state` 的实现 —— 设备链与引擎/会话读数

use serde_json::{Map, Value};

use yeban_model::{
    DeviceKind, EntityId, HistoryStats, RoutingKind, SessionRuntimeState, TrackV3, YebanProjectV1,
};

use super::error::Fault;
use crate::effect_params;
use crate::undo_session::UndoDisplay;

/// 会话里保留多少条**最近**的引擎读数（游标窗口）。
pub const READINGS_TAIL_CAPACITY: usize = 64;

/// 宿主注入的**引擎读数镜像**（只读快照，见模块文档的"为什么不是第二份状态"）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EngineReadings {
    /// 引擎当前**实际运行**的采样率（与工程的采样率对账用）。
    pub sample_rate: u32,
    /// 当前音频回调的缓冲帧数（`yeban-engine` 的设备协商结果）。
    pub buffer_frames: u32,
    /// `[ARCH-UI-002]` 主母线**积分**响度（LUFS）。`None` = **尚未测量**（独立 stdio 服务器今天即此 ⇒ 如实报 `null`）。
    pub integrated_lufs: Option<f32>,
    /// 瞬时窗口 LUFS。
    pub momentary_lufs: Option<f32>,
    /// 短时窗口 LUFS。
    pub short_term_lufs: Option<f32>,
    /// 响度范围（LRA，LU）。
    pub loudness_range_lu: Option<f32>,
    /// 真峰值（dBTP）。
    pub true_peak_dbtp: Option<f32>,
    /// ⭐ `#290`：引擎累计**真的生效**过的量化场景启动次数
    pub scene_launches_applied: Option<u64>,
    /// ⭐ **stage 29**：PDC **下游求和式**补偿里最大的一个补偿量（帧）。
    pub pdc_chain_compensation_max: Option<u32>,
    /// ⭐ **stage 29**：补偿量 **> 0** 的节点数（同上一字段的来源）。
    pub pdc_compensated_nodes: Option<usize>,
    /// ⭐ **stage 29**：**逐边**补偿里最大的一个补偿量（帧）。
    pub pdc_edge_compensation_max: Option<u32>,
    /// 节点补偿池槽位用尽而未能武装的节点数（累计；正常恒为 0）。
    pub pdc_unarmed_nodes: Option<u64>,
    /// 节点补偿被延迟线容量钳掉的帧数（累计；正常恒为 0）。
    pub pdc_clamped_frames: Option<u64>,
    /// 逐边补偿池槽位用尽而未能武装的边数（累计；正常恒为 0）。
    pub pdc_edge_unarmed_edges: Option<u64>,
    /// 逐边补偿被延迟线容量钳掉的帧数（累计；正常恒为 0）。
    pub pdc_edge_clamped_frames: Option<u64>,
    /// 逐件（lane）PDC 池槽位用尽而未能武装的组数（含余量源；累计；正常恒为 0）。
    pub lane_pdc_unarmed_groups: Option<u64>,
    /// 逐件（lane）PDC 被单槽容量钳掉的补齐帧数（累计；正常恒为 0）。
    pub lane_pdc_clamped_frames: Option<u64>,
    /// 限制器累计压降帧数（实时镜像）[P1-7]。
    pub limiter_gain_reductions: Option<u64>,
    /// 限制器最大压降（dB，`>= 0`，实时镜像）[P1-7]。
    pub limiter_max_reduction_db: Option<f32>,
    /// 插入动态级累计压降帧数（实时镜像）[P1-7]。
    pub insert_gain_reductions: Option<u64>,
    /// 插入动态级最大压降（dB，`>= 0`，实时镜像）[P1-7]。
    pub insert_max_reduction_db: Option<f32>,
    /// 插入动态级当前压降（dB，`>= 0`，实时镜像）[P1-7]。
    pub insert_current_reduction_db: Option<f32>,
}

/// ⭐ **stage 29**：宿主读到的 **PDC 读数**（`PerformanceLedger` 里与补偿有关的格）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PdcReadings {
    /// `PerformanceLedger::pdc_chain_compensation_max`（节点式峰值，帧）。
    pub chain_compensation_max: Option<u32>,
    /// `PerformanceLedger::pdc_compensated_nodes`（吃到补偿的节点数）。
    pub compensated_nodes: Option<usize>,
    /// `PerformanceLedger::pdc_edge_compensation_max`（逐边峰值，帧）。
    pub edge_compensation_max: Option<u32>,
    /// `PerformanceLedger::pdc_unarmed_nodes`（节点池未武装数，累计）。
    pub unarmed_nodes: Option<u64>,
    /// `PerformanceLedger::pdc_clamped_frames`（节点池钳制帧数，累计）。
    pub clamped_frames: Option<u64>,
    /// `PerformanceLedger::pdc_edge_unarmed_edges`（逐边池未武装边数，累计）。
    pub edge_unarmed_edges: Option<u64>,
    /// `PerformanceLedger::pdc_edge_clamped_frames`（逐边池钳制帧数，累计）。
    pub edge_clamped_frames: Option<u64>,
    /// `PerformanceLedger::lane_pdc_unarmed_groups`（逐件池未武装组数，累计）。
    pub lane_unarmed_groups: Option<u64>,
    /// `PerformanceLedger::lane_pdc_clamped_frames`（逐件池钳制帧数，累计）。
    pub lane_clamped_frames: Option<u64>,
}

impl Default for PdcReadings {
    /// 全部**缺席**（⛔ 不是 `0`）。
    fn default() -> Self {
        Self {
            chain_compensation_max: None,
            compensated_nodes: None,
            edge_compensation_max: None,
            unarmed_nodes: None,
            clamped_frames: None,
            edge_unarmed_edges: None,
            edge_clamped_frames: None,
            lane_unarmed_groups: None,
            lane_clamped_frames: None,
        }
    }
}

impl Default for EngineReadings {
    /// 全部读数**缺席**（与"测得静音"区分开 —— 账本第 327/328 轮）。
    fn default() -> Self {
        Self {
            sample_rate: 0,
            buffer_frames: 0,
            integrated_lufs: None,
            momentary_lufs: None,
            short_term_lufs: None,
            loudness_range_lu: None,
            true_peak_dbtp: None,
            scene_launches_applied: None,
            pdc_chain_compensation_max: None,
            pdc_compensated_nodes: None,
            pdc_edge_compensation_max: None,
            pdc_unarmed_nodes: None,
            pdc_clamped_frames: None,
            pdc_edge_unarmed_edges: None,
            pdc_edge_clamped_frames: None,
            lane_pdc_unarmed_groups: None,
            lane_pdc_clamped_frames: None,
            limiter_gain_reductions: None,
            limiter_max_reduction_db: None,
            insert_gain_reductions: None,
            insert_max_reduction_db: None,
            insert_current_reduction_db: None,
        }
    }
}

/// 走带子集的 JSON 形态：播放头轮询真正需要的那几格（T-FIX-2020354）。
///
/// 全量 `session` 段与瘦身轮询共用这一份拼装，⛔ 不许两处各写一份漂移。
#[must_use]
pub fn transport_value(
    session: &SessionRuntimeState,
    undo_cursor: usize,
    project: &YebanProjectV1,
) -> Value {
    let bar = session.playhead_bar_and_offset(
        project.time_signature.numerator,
        project.time_signature.denominator,
    );
    let timecode = yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map)
        .map_or_else(
            || format!("tick {}", session.playhead_ticks()),
            |grid| grid.timecode_at(session.playhead_ticks()),
        );
    serde_json::json!({
        "playheadTicks": session.playhead_ticks(),
        "timecode": timecode,
        "isPlaying": session.is_playing(),
        "transportState": if session.is_playing() { "playing" } else { "stopped" },
        "ticksPerBeat": SessionRuntimeState::ticks_per_beat(),
        "playheadBar": bar.map(|(bar, _)| bar),
        "playheadBarOffsetTicks": bar.map(|(_, offset)| offset),
        "undoCursor": undo_cursor,
    })
}

/// 会话读数的 JSON 形态（全量：走带子集 + 分支/任务/历史格）。
#[must_use]
pub fn session_value(inputs: SessionInputs<'_>, project: &YebanProjectV1) -> Value {
    let SessionInputs {
        session,
        undo,
        undo_cursor,
        history,
        state_revision: _,
    } = inputs;
    let mut value = transport_value(session, undo_cursor, project);
    if let Value::Object(fields) = &mut value {
        fields.insert(
            "branch".to_owned(),
            undo.branch_present.then(|| undo.branch.clone()).into(),
        );
        fields.insert("branchPresent".to_owned(), Value::from(undo.branch_present));
        fields.insert("taskCount".to_owned(), Value::from(session.tasks.len()));
        fields.insert(
            "pluginPids".to_owned(),
            Value::from(session.plugin_pids().into_iter().collect::<Vec<_>>()),
        );
        fields.insert(
            "openWindowCount".to_owned(),
            Value::from(session.open_windows.len()),
        );
        fields.insert("historyOps".to_owned(), Value::from(history.ops));
        fields.insert(
            "historyEstimatedBytes".to_owned(),
            Value::from(history.estimated_bytes),
        );
        fields.insert(
            "historyMaxCommits".to_owned(),
            Value::from(history.max_commits),
        );
        fields.insert(
            "historyPrunedTotal".to_owned(),
            Value::from(history.pruned_total),
        );
    }
    value
}

/// 引擎读数的 JSON 形态（`mirror == None` 时如实报告"不知道"）。
#[must_use]
pub fn engine_value(
    project: &YebanProjectV1,
    mirror: Option<EngineReadings>,
    scene_launches_applied: Option<u64>,
    pdc: Option<PdcReadings>,
) -> Value {
    let project_rate = project.sample_rate().hz();
    let (buffer_frames, mirror_rate, matches) = match mirror {
        Some(readings) => (
            Value::from(readings.buffer_frames),
            Value::from(readings.sample_rate),
            Value::from(readings.sample_rate == project_rate),
        ),
        None => (Value::Null, Value::Null, Value::Null),
    };
    let applied = scene_launches_applied
        .or_else(|| mirror.and_then(|readings| readings.scene_launches_applied));
    let pdc_chain_compensation_max = pdc
        .and_then(|readings| readings.chain_compensation_max)
        .or_else(|| mirror.and_then(|readings| readings.pdc_chain_compensation_max));
    let pdc_compensated_nodes = pdc
        .and_then(|readings| readings.compensated_nodes)
        .or_else(|| mirror.and_then(|readings| readings.pdc_compensated_nodes));
    let pdc_edge_compensation_max = pdc
        .and_then(|readings| readings.edge_compensation_max)
        .or_else(|| mirror.and_then(|readings| readings.pdc_edge_compensation_max));
    let pdc_unarmed_nodes = pdc
        .and_then(|readings| readings.unarmed_nodes)
        .or_else(|| mirror.and_then(|readings| readings.pdc_unarmed_nodes));
    let pdc_clamped_frames = pdc
        .and_then(|readings| readings.clamped_frames)
        .or_else(|| mirror.and_then(|readings| readings.pdc_clamped_frames));
    let pdc_edge_unarmed_edges = pdc
        .and_then(|readings| readings.edge_unarmed_edges)
        .or_else(|| mirror.and_then(|readings| readings.pdc_edge_unarmed_edges));
    let pdc_edge_clamped_frames = pdc
        .and_then(|readings| readings.edge_clamped_frames)
        .or_else(|| mirror.and_then(|readings| readings.pdc_edge_clamped_frames));
    let lane_pdc_unarmed_groups = pdc
        .and_then(|readings| readings.lane_unarmed_groups)
        .or_else(|| mirror.and_then(|readings| readings.lane_pdc_unarmed_groups));
    let lane_pdc_clamped_frames = pdc
        .and_then(|readings| readings.lane_clamped_frames)
        .or_else(|| mirror.and_then(|readings| readings.lane_pdc_clamped_frames));
    serde_json::json!({
        "sampleRate": project_rate,
        "sampleRateSource": "project.audio_config.sample_rate",
        "bufferFrames": buffer_frames,
        "bufferSource": if mirror.is_some() { "hostEngineMirror" } else { "unavailable" },
        "mirrorPresent": mirror.is_some(),
        "integratedLufs": mirror.and_then(|readings| readings.integrated_lufs),
        "momentaryLufs": mirror.and_then(|readings| readings.momentary_lufs),
        "shortTermLufs": mirror.and_then(|readings| readings.short_term_lufs),
        "loudnessRangeLu": mirror.and_then(|readings| readings.loudness_range_lu),
        "truePeakDbtp": mirror.and_then(|readings| readings.true_peak_dbtp),
        "sceneLaunchesApplied": applied,
        "sceneLaunchesAppliedSource": if applied.is_some() { "hostEngineMirror" } else { "unavailable" },
        "pdcChainCompensationMax": pdc_chain_compensation_max,
        "pdcCompensatedNodes": pdc_compensated_nodes,
        "pdcEdgeCompensationMax": pdc_edge_compensation_max,
        "pdcUnarmedNodes": pdc_unarmed_nodes,
        "pdcClampedFrames": pdc_clamped_frames,
        "pdcEdgeUnarmedEdges": pdc_edge_unarmed_edges,
        "pdcEdgeClampedFrames": pdc_edge_clamped_frames,
        "lanePdcUnarmedGroups": lane_pdc_unarmed_groups,
        "lanePdcClampedFrames": lane_pdc_clamped_frames,
        "limiterGainReductions": mirror.and_then(|readings| readings.limiter_gain_reductions),
        "limiterMaxReductionDb": mirror.and_then(|readings| readings.limiter_max_reduction_db),
        "insertGainReductions": mirror.and_then(|readings| readings.insert_gain_reductions),
        "insertMaxReductionDb": mirror.and_then(|readings| readings.insert_max_reduction_db),
        "insertCurrentReductionDb": mirror.and_then(|readings| readings.insert_current_reduction_db),
        "pdcSource": if pdc.is_some() { "hostPerformanceLedger" } else { "unavailable" },
        // T-FIX-2020453：无头会话无 mirror 时读数全 null，必须给可达的
        // 离线 analytic 路径，不得只留 null 让调用方无从下手。
        "nextStep": if mirror.is_none() {
            serde_json::json!({
                "tool": "yeban_render_master",
                "hint": "无头会话没有实时引擎 mirror，integratedLufs/truePeakDbtp/insertGainReductions 在此恒为 null；                         离线渲染一次后在回执 dynamicsMeters 读每轨 insert 的最大/平均增益衰减 dB，                         在 loudness 读积分响度与真峰值",
                "readings": ["dynamicsMeters", "loudness"],
            })
        } else {
            Value::Null
        },
        "mirrorSampleRate": mirror_rate,
        "sampleRateMatchesMirror": matches,
    })
}

/// 一条读数的 JSON 记录（游标段与当前读数**共用同一份字段拼装**，不许漂移）。
#[must_use]
pub fn readings_record(revision: u64, readings: EngineReadings) -> Value {
    serde_json::json!({
        "revision": revision,
        "sampleRate": readings.sample_rate,
        "bufferFrames": readings.buffer_frames,
        "integratedLufs": readings.integrated_lufs,
        "momentaryLufs": readings.momentary_lufs,
        "shortTermLufs": readings.short_term_lufs,
        "loudnessRangeLu": readings.loudness_range_lu,
        "truePeakDbtp": readings.true_peak_dbtp,
        "sceneLaunchesApplied": readings.scene_launches_applied,
        "pdcChainCompensationMax": readings.pdc_chain_compensation_max,
        "pdcCompensatedNodes": readings.pdc_compensated_nodes,
        "pdcEdgeCompensationMax": readings.pdc_edge_compensation_max,
        "pdcUnarmedNodes": readings.pdc_unarmed_nodes,
        "pdcClampedFrames": readings.pdc_clamped_frames,
        "pdcEdgeUnarmedEdges": readings.pdc_edge_unarmed_edges,
        "pdcEdgeClampedFrames": readings.pdc_edge_clamped_frames,
        "lanePdcUnarmedGroups": readings.lane_pdc_unarmed_groups,
        "lanePdcClampedFrames": readings.lane_pdc_clamped_frames,
    })
}

/// 客户端游标相对当前修订号的位置（T-FIX-2020354）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorState {
    /// 游标就是当前修订号：读数无变化，回 unchanged 瘦身回复。
    Current,
    /// 游标在保留窗口内：只回它之后的新读数（delta）。
    Behind,
    /// 游标比当前修订号还大（多半来自别的会话）：响亮标 agedOut 并回全量重置。
    Future,
    /// 游标已滑出保留窗口：中间读数找不回来，响亮标 agedOut 并回全量重置。
    AgedOut,
}

fn cursor_state(since: u64, revision: u64, tail: &[(u64, EngineReadings)]) -> CursorState {
    if since > revision {
        return CursorState::Future;
    }
    if since == revision {
        return CursorState::Current;
    }
    match tail.first() {
        Some((oldest, _)) if since.saturating_add(1) >= *oldest => CursorState::Behind,
        _ => CursorState::AgedOut,
    }
}

/// 游标段的 JSON 形态：`since` 之后**还没有被这个客户端见过**的读数（修订号严格递增）。
#[must_use]
pub fn readings_stream_value(
    since: Option<u64>,
    revision: u64,
    tail: &[(u64, EngineReadings)],
) -> Value {
    let Some(since) = since else {
        return Value::Null;
    };
    let state = cursor_state(since, revision, tail);
    let reset = matches!(state, CursorState::Future | CursorState::AgedOut);
    let updates: Vec<Value> = if reset {
        Vec::new()
    } else {
        tail.iter()
            .filter(|(revision, _)| *revision > since)
            .map(|(revision, readings)| readings_record(*revision, *readings))
            .collect()
    };
    serde_json::json!({
        "since": since,
        "revision": revision,
        "buffered": tail.len(),
        "agedOut": reset,
        "futureCursor": state == CursorState::Future,
        "updates": updates,
    })
}

/// 一条设备链的 JSON 形态（`slotIndex` 就是链上的位置，`ARCH-PDC-001` 的延迟逐台可见）。
#[must_use]
pub fn device_chain_value(track: &TrackV3) -> Value {
    device_chain_value_at_rate(track, yeban_model::DEFAULT_SAMPLE_RATE_HZ)
}

/// 同 [`device_chain_value`]，按给定采样率计算内置效果器的推导延迟 [P1-10]。
#[must_use]
pub fn device_chain_value_at_rate(track: &TrackV3, sample_rate: u32) -> Value {
    let mut devices: Vec<Value> = Vec::with_capacity(track.devices.len());
    let mut inserts: Vec<Value> = Vec::with_capacity(track.devices.len());
    for (slot_index, device) in track.devices.iter().enumerate() {
        let mut effects: Vec<&'static str> = Vec::new();
        let mut recognised_params: Vec<String> = Vec::new();
        let mut unrecognised_params: Vec<String> = Vec::new();
        let instrument = device.kind == DeviceKind::InternalInstrument;
        let instrument_param_recognised = |name: &str| {
            let lower = name.to_ascii_lowercase();
            yeban_model::builtin_instrument::is_consumed_instrument_param(&lower)
                || yeban_model::drums::consumes_drum_param(&lower)
        };
        for param in &device.params {
            if instrument {
                if instrument_param_recognised(&param.name) {
                    recognised_params.push(param.name.clone());
                } else {
                    unrecognised_params.push(param.name.clone());
                }
                continue;
            }
            match effect_params::recognise(&param.name) {
                Some((group, canonical)) => {
                    recognised_params.push(canonical.name.to_owned());
                    if !effects.contains(&group.id) {
                        effects.push(group.id);
                    }
                }
                None => unrecognised_params.push(param.name.clone()),
            }
        }
        // ISS-MXSH6OVT-CED5A5: internal instruments are active when not bypassed too.
        let active = !device.bypassed
            && matches!(
                device.kind,
                DeviceKind::InternalEffect | DeviceKind::InternalInstrument
            );
        let params: Vec<Value> = device
            .params
            .iter()
            .enumerate()
            .map(|(param_index, param)| {
                let recognised = effect_params::recognise(&param.name);
                let recognised_here = if instrument {
                    instrument_param_recognised(&param.name)
                } else {
                    recognised.is_some()
                };
                serde_json::json!({
                    "paramIndex": param_index,
                    "name": param.name.clone(),
                    "value": param.value,
                    "unit": param.unit.clone(),
                    "recognised": recognised_here,
                    "canonicalName": recognised.map(|(_, canonical)| canonical.name),
                    "effect": recognised.map(|(group, _)| group.id),
                })
            })
            .collect();
        let effective_latency = if device.bypassed {
            0
        } else {
            yeban_render::inserts::devices_derived_latency_frames(
                std::slice::from_ref(device),
                sample_rate,
            )
        };
        devices.push(serde_json::json!({
            "slotIndex": slot_index,
            "deviceId": device.id.to_canonical_string(),
            "name": device.name.clone(),
            "kind": enum_name(&device.kind),
            "bypassed": device.bypassed,
            "latencySamples": effective_latency,
            "declaredLatencySamples": device.latency_samples,
            "effectiveLatencySamples": effective_latency,
            "paramCount": device.params.len(),
            "params": params,
            "active": active,
            "effects": effects,
            "recognisedParamCount": recognised_params.len(),
            "unrecognisedParamCount": unrecognised_params.len(),
        }));
        inserts.push(serde_json::json!({
            "slotIndex": slot_index,
            "deviceId": device.id.to_canonical_string(),
            "deviceName": device.name.clone(),
            "deviceKind": enum_name(&device.kind),
            "bypassed": device.bypassed,
            "active": active,
            "effects": effects,
            "recognisedParams": recognised_params,
            "unrecognisedParams": unrecognised_params,
        }));
    }
    let total_latency = u64::from(yeban_render::inserts::devices_derived_latency_frames(
        &track.devices,
        sample_rate,
    ));
    serde_json::json!({
        "id": track.id.to_canonical_string(),
        "name": track.name.clone(),
        "kind": enum_name(&track.kind),
        "deviceCount": track.devices.len(),
        "totalLatencySamples": total_latency,
        "devices": devices,
        "inserts": inserts,
    })
}

/// 一条路由边是不是**发送**（`SendToAux`）—— 只看种类，不看增益。
#[must_use]
pub fn send_edges_value(project: &YebanProjectV1, source: Option<EntityId>) -> Value {
    let name_of = |id: EntityId| {
        project
            .track(&id)
            .ok()
            .map(|track| track.name.clone())
            .map_or(Value::Null, Value::from)
    };
    let sends: Vec<Value> = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind == RoutingKind::SendToAux)
        .filter(|edge| source.is_none_or(|id| edge.source_node == id))
        .map(|edge| {
            serde_json::json!({
                "edgeId": edge.id.to_canonical_string(),
                "kind": enum_name(&edge.kind),
                "sourceNode": edge.source_node.to_canonical_string(),
                "sourceName": name_of(edge.source_node),
                "destinationNode": edge.destination_node.to_canonical_string(),
                "destinationName": name_of(edge.destination_node),
                "gainDb": edge.gain_db,
                "gainSource": "project.routing_graph.edges[].gain_db (null = 单位增益)",
            })
        })
        .collect();
    Value::Array(sends)
}

/// 读数**游标**的三样东西：当前修订号、保留窗口、以及客户端的游标。
#[derive(Clone, Copy, Debug)]
pub struct ReadingsCursor<'a> {
    /// 会话当前的读数修订号（`0` = 从未注入）。
    pub revision: u64,
    /// 最近注入的读数（含修订号），按修订递增。
    pub tail: &'a [(u64, EngineReadings)],
    /// 客户端的游标（`None` = 本次调用不带增量段）。
    pub since: Option<u64>,
}

/// 宿主注入的读数三件：完整镜像、单独注入的场景启动计数、PDC 标量读数。
#[derive(Clone, Copy, Debug)]
pub struct HostReadings {
    /// 完整读数镜像（`None` = 宿主未注入完整快照）。
    pub mirror: Option<EngineReadings>,
    /// 单独注入的场景启动计数（优先于镜像里的同名格）。
    pub scene_launches_applied: Option<u64>,
    /// 单独注入的 PDC 读数（逐格优先于镜像里的同名格）。
    pub pdc: Option<PdcReadings>,
}

/// 会话侧的四样输入：运行态、撤销显示态、可撤销步数、历史规模。
#[derive(Clone, Copy, Debug)]
pub struct SessionInputs<'a> {
    /// 会话运行态（走带位置 / 播放态）。
    pub session: &'a SessionRuntimeState,
    /// 撤销显示态（活跃分支真名 + 是否真有该分支）。
    pub undo: &'a UndoDisplay,
    /// 可撤销步数（= 已应用 op 数，与 `yeban_undo` 的 `before.undoable` 同值）。
    pub undo_cursor: usize,
    /// 历史规模读数。
    pub history: &'a HistoryStats,
    /// 会话状态修订号（工程侧段的指纹：瘦身回复带它，客户端与上次全量比对，
    /// 变了就该无 `since` 重查工程侧段，⛔ 不把旧段当现行）。
    pub state_revision: u64,
}

/// 一条音轨的设备链段（含派生总延迟与该轨 sends），全量与 delta 共用。
fn track_value(project: &YebanProjectV1, track: &TrackV3) -> Value {
    let sr = project.audio_config.sample_rate.hz();
    let mut value = device_chain_value_at_rate(track, sr);
    if let Value::Object(fields) = &mut value {
        let latencies = yeban_render::render::track_latencies(&project.tracks, sr);
        let derived = u64::from(latencies.get(&track.id).copied().unwrap_or(0));
        fields.insert("totalLatencySamples".to_owned(), Value::from(derived));
        fields.insert(
            "sends".to_owned(),
            send_edges_value(project, Some(track.id)),
        );
        fields.insert(
            "sidechain".to_owned(),
            sidechain_track_value(project, track),
        );
    }
    value
}

/// 音轨的侧链接驳读数：是否具备启用的 key 消费器件 + 指向该轨的入边 /
/// 从该轨发出的出边逐边披露（含边 id、两端身份与接驳状态）。
fn sidechain_track_value(project: &YebanProjectV1, track: &TrackV3) -> Value {
    let enabled_ids: Vec<String> = track
        .devices
        .iter()
        .filter(|device| super::render::device_has_enabled_key_consumer(device))
        .map(|device| device.id.to_canonical_string())
        .collect();
    let has_consumer = !enabled_ids.is_empty();
    let name_of = |id: EntityId| project.tracks.get(&id).map(|item| item.name.clone());
    let mut incoming = Vec::new();
    let mut outgoing = Vec::new();
    for edge in project.routing_graph.edges.values() {
        if edge.kind != RoutingKind::Sidechain {
            continue;
        }
        if edge.destination_node == track.id {
            incoming.push(serde_json::json!({
                "edgeId": edge.id.to_canonical_string(),
                "edgeKind": "Sidechain",
                "sourceNode": edge.source_node.to_canonical_string(),
                "sourceName": name_of(edge.source_node),
                "destinationNode": edge.destination_node.to_canonical_string(),
                "gainDb": edge.gain_db,
                "consumerConnected": has_consumer,
            }));
        }
        if edge.source_node == track.id {
            let destination_has_consumer =
                project
                    .tracks
                    .get(&edge.destination_node)
                    .is_some_and(|dest| {
                        dest.devices
                            .iter()
                            .any(super::render::device_has_enabled_key_consumer)
                    });
            outgoing.push(serde_json::json!({
                "edgeId": edge.id.to_canonical_string(),
                "edgeKind": "Sidechain",
                "destinationNode": edge.destination_node.to_canonical_string(),
                "destinationName": name_of(edge.destination_node),
                "gainDb": edge.gain_db,
                "destinationHasKeyConsumer": destination_has_consumer,
            }));
        }
    }
    serde_json::json!({
        "hasEnabledKeyConsumer": has_consumer,
        "enabledKeyConsumerDeviceIds": enabled_ids,
        "incomingCount": incoming.len(),
        "outgoingCount": outgoing.len(),
        "incoming": incoming,
        "outgoing": outgoing,
    })
}

/// 组装一次查询的 `data`。
///
/// 三条构建路径（T-FIX-2020354，瘦身路径⛔不先建全量再裁剪）：
/// - 无 `since` 且非 `transportOnly`：既有全量快照，形态不变（只多一个
///   `stateRevision` 指纹格）；
/// - `transportOnly`（无 `since`）：只建走带子集 + 修订号，播放头轮询用；
/// - 带有效 `since`：只建走带子集 + 游标之后的新读数（无变化 = `unchanged`），
///   点名音轨时附带该轨段与 sends；`gainStaging` 等工程侧段不构建，
///   客户端拿 `stateRevision` 与上次全量比对，变了就无 `since` 重查；
/// - `since` 是未来游标或已 aged out：回全量快照并响亮标
///   `agedOut`/`futureCursor`/`cursorReset` + 指引，⛔不静默冒充增量。
pub fn snapshot(
    project: &YebanProjectV1,
    session: SessionInputs<'_>,
    host: HostReadings,
    track_id: Option<EntityId>,
    readings: ReadingsCursor<'_>,
    transport_only: bool,
) -> Result<Value, Fault> {
    let track = track_id
        .map(|id| {
            project
                .track(&id)
                .map_err(|error| super::error::from_model("音轨查找", &error))
        })
        .transpose()?;
    let cursor = readings
        .since
        .map(|since| cursor_state(since, readings.revision, readings.tail));
    let reset = matches!(cursor, Some(CursorState::Future | CursorState::AgedOut));

    if transport_only && readings.since.is_none() {
        let mut data = Map::new();
        data.insert(
            "session".to_owned(),
            transport_value(session.session, session.undo_cursor, project),
        );
        data.insert(
            "engine".to_owned(),
            serde_json::json!({
                "readingsRevision": readings.revision,
                "mirrorPresent": host.mirror.is_some(),
            }),
        );
        data.insert(
            "stateRevision".to_owned(),
            Value::from(session.state_revision),
        );
        data.insert("transportOnly".to_owned(), Value::from(true));
        return Ok(Value::Object(data));
    }

    if let Some(state) = cursor.filter(|_| !reset) {
        let mut data = Map::new();
        data.insert(
            "session".to_owned(),
            transport_value(session.session, session.undo_cursor, project),
        );
        data.insert(
            "engine".to_owned(),
            serde_json::json!({
                "readingsRevision": readings.revision,
                "mirrorPresent": host.mirror.is_some(),
            }),
        );
        data.insert(
            "readingsStream".to_owned(),
            readings_stream_value(readings.since, readings.revision, readings.tail),
        );
        if let Some(track) = track {
            data.insert("track".to_owned(), track_value(project, track));
            // ISS-MY6T2T56: filter delta sends by requested track_id matching full snapshot.
            data.insert("sends".to_owned(), send_edges_value(project, track_id));
        }
        data.insert(
            "stateRevision".to_owned(),
            Value::from(session.state_revision),
        );
        data.insert("delta".to_owned(), Value::from(true));
        data.insert(
            "unchanged".to_owned(),
            Value::from(state == CursorState::Current),
        );
        if transport_only {
            data.insert("transportOnly".to_owned(), Value::from(true));
        }
        return Ok(Value::Object(data));
    }

    let mut data = Map::new();
    data.insert("session".to_owned(), session_value(session, project));
    let mut engine = engine_value(project, host.mirror, host.scene_launches_applied, host.pdc);
    if let Value::Object(fields) = &mut engine {
        fields.insert(
            "readingsRevision".to_owned(),
            Value::from(readings.revision),
        );
    }
    data.insert("engine".to_owned(), engine);
    let stream = readings_stream_value(readings.since, readings.revision, readings.tail);
    if !stream.is_null() {
        data.insert("readingsStream".to_owned(), stream);
    }
    data.insert(
        "track".to_owned(),
        track.map_or(Value::Null, |track| track_value(project, track)),
    );
    if track_id.is_some() {
        // ISS-MY7UFN8L-0C16AA: filter sends by requested track_id instead of dumping all project sends.
        data.insert("sends".to_owned(), send_edges_value(project, track_id));
    }
    data.insert("gainStaging".to_owned(), gain_staging_value(project));
    data.insert(
        "cueMonitor".to_owned(),
        serde_json::json!({
            "soloMode": "sip",
            "supportedModes": ["sip", "pfl", "afl"],
            "cueOutputRule": "ch 3-4 when outputChannels >= 4; optional ch 1-2 foldback via Control Room Cue->Main toggle",
            "armedInputRoutings": project.tracks.iter()
                .filter(|(id, t)| **id != project.master_bus_track_id && t.is_armed())
                .map(|(id, t)| serde_json::json!({
                    "trackId": id.to_canonical_string(),
                    "name": t.name,
                    "inputChannels": t.input_channels,
                }))
                .collect::<Vec<_>>(),
        }),
    );
    data.insert(
        "stateSources".to_owned(),
        serde_json::json!({
            "playhead": "yeban_model::SessionRuntimeState",
            "sampleRate": "project.audio_config.sample_rate",
            "bufferFrames": "host injected EngineReadings mirror",
            "devices": "project.tracks[].devices",
            "inserts": "project.tracks[].devices (recognised against crate::effect_params)",
            "sends": "project.routing_graph.edges where kind == SendToAux",
            "sidechain": "project.routing_graph.edges where kind == Sidechain + project.tracks[].devices[].bypassed/params (enabled key consumer check: compressor_enabled / threshold_db / mb_/gate_/deq_/dyn_eq_)",
            "gainStaging": "static pre-render calculation from track.volume_db, audio clip gain_db, and enabled TrackVolume automation",
            "cueMonitor": "Control Room Cue/PFL/AFL bus policy + armed track inputChannels from project.tracks",
            "undoCursor": "undo_session::UndoState::display().undoable (applied op count; same value as yeban_undo before.undoable) [#177]",
            "timecode": "BarGrid::timecode_at(session.playhead_ticks) — 与顶栏同一口径 (T-FIX-2005299)",
            "branch": "undo_session::UndoDisplay.branch — 无分支时为 null (T-FIX-2005299)",
            "branchPresent": "undo_session::UndoDisplay.branch_present — 图谱里是否真有该分支 (T-FIX-2005299)",
            "historyOps": "yeban_model::CommitGraph::history_stats().ops (T-FIX-2002225)",
            "historyEstimatedBytes": "yeban_model::CommitGraph::history_stats().estimated_bytes, shallow estimate (T-FIX-2002225)",
            "historyMaxCommits": "yeban_model::CommitGraph::history_stats().max_commits, 0 = unbounded (T-FIX-2002225)",
            "historyPrunedTotal": "yeban_model::CommitGraph::history_stats().pruned_total (T-FIX-2002225)",
            "readingsRevision": "host injected EngineReadings mirror (monotonic)",
            "sceneLaunchesApplied": "host injected EngineStats::scene_launches_applied (None = this engine generation cannot read it)",
        }),
    );
    data.insert(
        "stateRevision".to_owned(),
        Value::from(session.state_revision),
    );
    if reset {
        data.insert("agedOut".to_owned(), Value::from(true));
        data.insert(
            "futureCursor".to_owned(),
            Value::from(cursor == Some(CursorState::Future)),
        );
        data.insert("cursorReset".to_owned(), Value::from(true));
        data.insert("unchanged".to_owned(), Value::from(false));
        data.insert(
            "hint".to_owned(),
            Value::from(
                "since 游标已失效 (未来游标或超出保留窗口): 本次回的是全量快照而非增量;                  之后请用本次 engine.readingsRevision 作 since 继续轮询, 或 transportOnly 只查走带",
            ),
        );
    }
    Ok(Value::Object(data))
}

/// `serde` 派生名（与 `project.json` 同一份词汇表；失败时 `"unknown"`，绝不 panic）。
fn enum_name<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// 当前没有活跃工程时的**明确**错误（本工具需要工程才能报采样率与设备链）。
#[must_use]
pub fn needs_project() -> Fault {
    Fault::no_active_project("当前没有活跃工程")
}

/// Static pre-render gain staging across all non-master tracks (volume, audio clip gain, and
/// enabled `TrackVolume` automation peak).
#[must_use]
fn gain_staging_value(project: &YebanProjectV1) -> Value {
    let master_volume_db = project
        .tracks
        .get(&project.master_bus_track_id)
        .map_or(0.0, |t| t.volume_db);
    let mut tracks = Vec::new();
    let mut any_headroom_risk = master_volume_db > 0.0;
    for (track_id, track) in &project.tracks {
        if *track_id == project.master_bus_track_id {
            continue;
        }
        let max_clip_gain_db = track
            .clips
            .values()
            .filter(|placement| !placement.muted)
            .filter_map(|placement| project.clip_pool.get(&placement.clip_id))
            .filter_map(|clip| match &clip.content {
                yeban_model::ClipContent::Audio { gain_db, .. } if gain_db.is_finite() => {
                    Some(*gain_db)
                }
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        let mut device_positive_boost_db = 0.0_f32;
        for dev in &track.devices {
            if dev.bypassed {
                continue;
            }
            for param in &dev.params {
                if matches!(
                    param.name.to_ascii_lowercase().as_str(),
                    "input_gain_db"
                        | "output_gain_db"
                        | "strip_input_gain_db"
                        | "strip_output_gain_db"
                        | "trim_db"
                        | "output_db"
                        | "exciter_trim_db"
                        | "comb_output_db"
                        | "delay_output_db"
                        | "makeup_db"
                ) && param.value.is_finite()
                    && param.value > 0.0
                {
                    device_positive_boost_db += param.value;
                }
            }
        }
        let max_auto_db: Option<f32> = track
            .automation_lanes
            .values()
            .filter(|lane| {
                lane.read_enabled
                    && matches!(
                        lane.target,
                        yeban_model::AutomationTarget::TrackVolume { .. }
                    )
            })
            .flat_map(|lane| lane.points.values())
            .map(|pt| pt.value)
            .filter(|v| v.is_finite())
            .reduce(f32::max);
        let effective_peak_gain_db = track.volume_db.max(max_auto_db.unwrap_or(track.volume_db))
            + max_clip_gain_db
            + device_positive_boost_db;
        let headroom_risk = effective_peak_gain_db > 6.0 && !track.mute;
        if headroom_risk {
            any_headroom_risk = true;
        }
        tracks.push(serde_json::json!({
            "trackId": track_id.to_canonical_string(),
            "name": track.name.clone(),
            "volumeDb": track.volume_db,
            "mute": track.mute,
            "solo": track.solo,
            "maxClipGainDb": max_clip_gain_db,
            "devicePositiveBoostDb": device_positive_boost_db,
            "maxAutomatedVolumeDb": max_auto_db,
            "effectivePeakGainDb": effective_peak_gain_db,
            "headroomRisk": headroom_risk,
        }));
    }
    serde_json::json!({
        "masterVolumeDb": master_volume_db,
        "anyHeadroomRisk": any_headroom_risk,
        "tracks": tracks,
    })
}
