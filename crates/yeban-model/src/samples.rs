//! 规范样本导出（跨语言契约对账的**非测试**入口）[MUST-GATE-010, TEST-SPEC-005]。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::ModelError;
use crate::ids::{AssetHash, EntityId};
use crate::music::{CurveType, MidiNote};
use crate::ops::{Op, OpOrigin, StampedOp};
use crate::project::{
    AssetMetadata, AutomationLane, AutomationPoint, AutomationTarget, AutomationValueDomain,
    AutomationWriteMode, BitDepth, BlockSize, ClipContent, ClipPlacement, ClipPoolEntry,
    DEFAULT_RNG_SEED, DeviceDefinition, DeviceKind, LaneChainDef, LaunchQuantization, LoopConfig,
    MIN_READER_VERSION, MacroMapping, MacroParameter, MediaKind, PROJECT_SCHEMA_VERSION, PanLaw,
    ParameterValue, ProjectAudioConfig, ProjectMetadata, RoutingEdge, RoutingGraph, RoutingKind,
    SampleRate, SceneV3, SectionV3, TimeSignature, TrackKind, TrackV3, TransportConfig,
    YebanProjectV1,
};

/// 默认样本目录名（相对工作区 `target/`）。
pub const SAMPLES_DIR_NAME: &str = "schema-samples";

/// `project` 样本：默认（空）工程。
pub const PROJECT_DEFAULT_FILE: &str = "project.default.json";

/// `project` 样本：填满全部子类型的工程。
pub const PROJECT_FILLED_FILE: &str = "project.filled.json";

/// `project` 样本：相位对齐与逐件链字段齐全的工程 + 显式 `"channel": null`。
pub const PROJECT_PHASE_ALIGN_FILE: &str = "project.phase-align.json";

/// `ops` 样本：最小 `StampedOp` 信封。
pub const OPS_DEFAULT_FILE: &str = "ops.default.json";

/// `ops` 样本：最丰富 `StampedOp` 信封（`McpProposal` 来源 + 原子 `Batch`）。
pub const OPS_FILLED_FILE: &str = "ops.filled.json";

/// `ops` 样本：`McpEdit` 来源（MCP 直接编辑、**无提案身份**）。
pub const OPS_MCP_EDIT_FILE: &str = "ops.mcp-edit.json";

/// 样本里统一使用的时间戳（2025-10-05T00:00:00Z 附近的一个整数毫秒值）。
pub const SAMPLE_TIMESTAMP: u64 = 1_760_000_000_000;

/// 规范样本使用**稳定的包版本**，不跟随构建标识。
const SAMPLE_WRITER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 样本导出失败。
#[derive(Debug, thiserror::Error)]
pub enum SampleExportError {
    /// 文件系统错误。
    #[error("写入样本失败: {0}")]
    Io(#[from] std::io::Error),
    /// JSON 序列化错误。
    #[error("序列化样本失败: {0}")]
    Serialize(#[from] serde_json::Error),
    /// 工程样本未通过模型层结构校验。
    #[error("样本 `{file}` 未通过结构校验: {source}")]
    InvalidProject {
        /// 文件名。
        file: String,
        /// 模型层错误。
        source: ModelError,
    },
    /// `StampedOp` 的 `op` 信封形状不合法（必须恰好一个变体键）。
    #[error("样本 `{file}` 的 op 信封非法: {detail}")]
    InvalidOpEnvelope {
        /// 文件名。
        file: String,
        /// 人话解释。
        detail: String,
    },
}

/// 构造确定性的规范 ULID 文本（前 6 位固定，余下 20 位十进制序号）。
pub(crate) fn fixture_id(index: u128) -> EntityId {
    use std::str::FromStr as _;
    EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("canonical fixture ulid")
}

/// 最小主总线音轨夹具。
pub(crate) fn master_track(id: EntityId) -> TrackV3 {
    TrackV3 {
        id,
        name: "Master".to_owned(),
        kind: TrackKind::Master,
        ..TrackV3::default()
    }
}

/// 最小 MIDI 音轨夹具。
pub(crate) fn midi_track(id: EntityId) -> TrackV3 {
    TrackV3 {
        id,
        name: "Lead".to_owned(),
        ..TrackV3::default()
    }
}

/// 空 MIDI 片段夹具。
pub(crate) fn midi_clip(id: EntityId) -> ClipPoolEntry {
    ClipPoolEntry {
        id,
        name: "Clip".to_owned(),
        content: ClipContent::default(),
    }
}

/// 默认工程样本（合法、可读、**0 条音轨 ＋ 恰 1 条主总线**）。
#[must_use]
pub fn default_project() -> YebanProjectV1 {
    let master_id = fixture_id(1);
    let mut project = YebanProjectV1 {
        writer_version: SAMPLE_WRITER_VERSION.to_owned(),
        license: Some("GPL-3.0-only".to_owned()),
        attribution: Some("Yeban project contributors".to_owned()),
        ..YebanProjectV1::default()
    };
    project.tracks.insert(master_id, master_track(master_id));
    project.master_bus_track_id = master_id;
    project.routing_graph.nodes.push(master_id);
    project
}

/// 构造一个把全部子类型都填满的规范样本（样本 JSON 必须逐字节稳定）。
pub fn filled_project() -> YebanProjectV1 {
    let master_id = fixture_id(1);
    let lead_id = fixture_id(2);
    let bass_id = fixture_id(3);
    let aux_id = fixture_id(4);

    let mut lead = midi_track(lead_id);
    lead.volume_db = -3.0;
    lead.pan = -0.25;
    lead.color = Some("#FF8800".to_owned());
    lead.devices = vec![DeviceDefinition {
        id: fixture_id(20),
        name: "Yeban PolySynth".to_owned(),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: vec![
            ParameterValue {
                name: "cutoff".to_owned(),
                value: 1200.0,
                unit: Some("Hz".to_owned()),
                param_id: None,
            },
            ParameterValue {
                name: "resonance".to_owned(),
                value: 0.35,
                unit: Some("%".to_owned()),
                param_id: None,
            },
        ],
        latency_samples: 32,
        plugin: None,
        ir_asset: None,
    }];
    lead.macros = vec![MacroParameter {
        name: "Brightness".to_owned(),
        value: 0.5,
        mappings: vec![MacroMapping {
            target: AutomationTarget::DeviceParam {
                track_id: lead_id,
                slot_index: 0,
                param_index: 0,
            },
            depth: 0.8,
        }],
    }];
    lead.automation_lanes.insert(
        AutomationTarget::TrackVolume { track_id: lead_id },
        AutomationLane {
            target: AutomationTarget::TrackVolume { track_id: lead_id },
            points: BTreeMap::from([
                (
                    fixture_id(40),
                    AutomationPoint {
                        id: fixture_id(40),
                        tick: 0,
                        value: -6.0,
                        curve: CurveType::Linear,
                    },
                ),
                (
                    fixture_id(41),
                    AutomationPoint {
                        id: fixture_id(41),
                        tick: 3840,
                        value: 0.0,
                        curve: CurveType::SCurve,
                    },
                ),
            ]),
            read_enabled: true,
            write_mode: AutomationWriteMode::Touch,
            domain: Some(AutomationValueDomain::new(-60.0, 12.0).expect("音量取值域端点必然有限")),
            bound_device_id: None,
        },
    );

    let clip_id = fixture_id(10);
    let mut clip = midi_clip(clip_id);
    if let Some(notes) = clip.content.notes_mut() {
        for (index, (start_tick, pitch)) in [(0_u64, 60_u8), (960, 64), (1920, 67), (2880, 72)]
            .into_iter()
            .enumerate()
        {
            let note_id = fixture_id(100 + index as u128);
            notes.insert(
                note_id,
                MidiNote {
                    probability: if index == 3 { Some(0.75) } else { None },
                    ratchet: if index == 1 { Some(2) } else { None },
                    micro_timing_ticks: if index == 2 { Some(-12) } else { None },
                    syllable: Some(["do", "re", "mi", "fa"][index].to_owned()),
                    ..MidiNote::new(note_id, start_tick, pitch, 480)
                },
            );
        }
    }

    let kick_bytes = filled_kick_wav();
    let asset_hash = AssetHash::of_bytes(&kick_bytes);
    let asset_byte_len = u64::try_from(kick_bytes.len()).expect("WAV 字节数必然放得进 u64");

    let audio_clip_id = fixture_id(11);
    let audio_clip = ClipPoolEntry {
        id: audio_clip_id,
        name: "Kick".to_owned(),
        content: ClipContent::Audio {
            asset: asset_hash.clone(),
            gain_db: -1.5,
            stretch_ratio: 1.25,
            pitch_shift_cents: 200.0,
            reverse: false,
            pan: 0.0,
            send_db: -60.0,
        },
    };

    let placement_id = fixture_id(50);
    lead.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 3840,
            loop_config: LoopConfig {
                enabled: true,
                start_tick: 0,
                end_tick: 3840,
            },
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    let audio_placement_id = fixture_id(51);
    let mut bass = TrackV3 {
        id: bass_id,
        name: "Bass".to_owned(),
        kind: TrackKind::Audio,
        volume_db: -6.0,
        pan: 0.0,
        mute: false,
        solo: false,
        solo_safe: false,
        folder_id: None,
        color: Some("#3366FF".to_owned()),
        ..TrackV3::default()
    };
    bass.clips.insert(
        audio_placement_id,
        ClipPlacement {
            id: audio_placement_id,
            clip_id: audio_clip_id,
            start_tick: 1920,
            duration_ticks: 960,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );

    let aux = TrackV3 {
        id: aux_id,
        name: "Aux Reverb".to_owned(),
        kind: TrackKind::AuxReturn,
        volume_db: -9.0,
        ..TrackV3::default()
    };

    let lead_to_master = fixture_id(60);
    let bass_to_master = fixture_id(61);
    let lead_to_aux = fixture_id(62);
    let mut edges = BTreeMap::new();
    for (id, source, destination, kind, gain_db) in [
        (
            lead_to_master,
            lead_id,
            master_id,
            RoutingKind::TrackToBus,
            None,
        ),
        (
            bass_to_master,
            bass_id,
            master_id,
            RoutingKind::TrackToBus,
            None,
        ),
        (
            lead_to_aux,
            lead_id,
            aux_id,
            RoutingKind::SendToAux,
            Some(-12.0),
        ),
    ] {
        edges.insert(
            id,
            RoutingEdge {
                id,
                source_node: source,
                destination_node: destination,
                kind,
                gain_db,
                source_lane: None,
                dest_lane: None,
            },
        );
    }

    edges.insert(
        fixture_id(64),
        RoutingEdge {
            id: fixture_id(64),
            source_node: lead_id,
            destination_node: bass_id,
            kind: RoutingKind::Sidechain,
            gain_db: None,
            source_lane: Some(35),
            dest_lane: Some(36),
        },
    );

    YebanProjectV1 {
        schema_version: PROJECT_SCHEMA_VERSION,
        min_reader_version: MIN_READER_VERSION,
        writer_version: SAMPLE_WRITER_VERSION.to_owned(),
        id: fixture_id(999),
        title: "Yeban Model Core Sample".to_owned(),
        author: "Yeban project contributors".to_owned(),
        license: Some("GPL-3.0-only".to_owned()),
        attribution: Some("Yeban project contributors".to_owned()),
        bpm: 128.0,
        tempo_map: BTreeMap::from([(7680, 132.0)]),
        time_signature: TimeSignature {
            numerator: 4,
            denominator: 4,
        },
        time_signature_map: BTreeMap::from([(
            7680,
            TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        )]),
        key_signature: None,
        audio_config: ProjectAudioConfig {
            sample_rate: SampleRate::Hz48000,
            block_size: BlockSize::Frames256,
            bit_depth: BitDepth::Float32,
            pan_law: PanLaw::ConstantPowerMinus3dB,
        },
        rng_seed: DEFAULT_RNG_SEED,
        metadata: ProjectMetadata {
            description: "Cross-implementation schema sample".to_owned(),
            created_at_unix_ms: 1_760_000_000_000,
            modified_at_unix_ms: 1_760_000_000_000,
            tags: vec!["sample".to_owned(), "schema".to_owned()],
            unknown_fields: std::collections::BTreeMap::new(),
        },
        transport: TransportConfig {
            metronome_enabled: false,
            metronome_volume: crate::project::METRONOME_VOLUME_DEFAULT,
            count_in_bars: 2,
            launch_quantization: LaunchQuantization::Bar,
            punch_in_tick: None,
            punch_out_tick: None,
            cycle_start_tick: None,
            cycle_end_tick: None,
            cycle_enabled: false,
            playhead_ticks: None,
        },
        markers: Vec::new(),
        sections: BTreeMap::from([
            (
                fixture_id(70),
                SectionV3 {
                    id: fixture_id(70),
                    name: "Intro".to_owned(),
                    start_tick: 0,
                    end_tick: 7680,
                    color: Some("#22AA88".to_owned()),
                },
            ),
            (
                fixture_id(71),
                SectionV3 {
                    id: fixture_id(71),
                    name: "Drop".to_owned(),
                    start_tick: 7680,
                    end_tick: 15360,
                    color: None,
                },
            ),
        ]),
        tracks: BTreeMap::from([
            (master_id, master_track(master_id)),
            (lead_id, lead),
            (bass_id, bass),
            (aux_id, aux),
        ]),
        track_order: Vec::new(),
        take_groups: BTreeMap::new(),
        placement_cues: BTreeMap::new(),
        master_bus_track_id: master_id,
        routing_graph: RoutingGraph {
            nodes: vec![master_id, lead_id, bass_id, aux_id],
            edges,
        },
        scenes: BTreeMap::from([(
            fixture_id(80),
            SceneV3 {
                id: fixture_id(80),
                name: "Scene 1".to_owned(),
                tempo: Some(128.0),
                color: None,
                slots: Default::default(),
            },
        )]),
        clip_pool: BTreeMap::from([(clip_id, clip), (audio_clip_id, audio_clip)]),
        assets: BTreeMap::from([(
            asset_hash.clone(),
            AssetMetadata {
                hash: asset_hash,
                original_path: "samples/kick.wav".to_owned(),
                byte_len: asset_byte_len,
                media_kind: MediaKind::Audio,
                license: "CC0-1.0".to_owned(),

                frames: None,
                sample_rate: None,
            },
        )]),
        embedded_samples: BTreeMap::new(),
        lyrics: Vec::new(),
        chords: Vec::new(),
        mod_routes: Vec::new(),
        unknown_fields: BTreeMap::new(),
    }
}

/// `ops` 样本：最小信封 —— `UserUi` 来源 + 一个自足的 `SetSection`。
#[must_use]
pub fn default_stamped_op() -> StampedOp {
    let section_id = fixture_id(70);
    StampedOp::new(
        OpOrigin::UserUi,
        SAMPLE_TIMESTAMP,
        Op::SetSection {
            section_id,
            old_section: None,
            new_section: SectionV3 {
                id: section_id,
                name: "Intro".to_owned(),
                start_tick: 0,
                end_tick: 7680,
                color: Some("#22AA88".to_owned()),
            },
        },
    )
}

/// `ops` 样本：最丰富信封 —— `McpProposal` 来源 + 原子 `Batch`（AI 提案一键撤销的形状）。
#[must_use]
pub fn filled_stamped_op() -> StampedOp {
    let lead_id = fixture_id(2);
    let aux_id = fixture_id(4);
    let clip_id = fixture_id(10);
    let volume_target = AutomationTarget::TrackVolume { track_id: lead_id };
    let existing_point = AutomationPoint {
        id: fixture_id(40),
        tick: 0,
        value: -6.0,
        curve: CurveType::Linear,
    };
    StampedOp::new(
        OpOrigin::McpProposal {
            proposal_id: fixture_id(9001),
            agent_name: "yeban-agent".to_owned(),
        },
        SAMPLE_TIMESTAMP,
        Op::Batch {
            ops: vec![
                Op::AddNote {
                    track_id: lead_id,
                    clip_id,
                    note: MidiNote {
                        probability: Some(0.75),
                        ratchet: Some(2),
                        micro_timing_ticks: Some(-12),
                        syllable: Some("la".to_owned()),
                        ..MidiNote::new(fixture_id(104), 3840, 74, 480)
                    },
                },
                Op::SetAutomationPoint {
                    target: volume_target,
                    point_id: existing_point.id,
                    old_point: Some(existing_point),
                    new_point: AutomationPoint {
                        id: existing_point.id,
                        tick: 3840,
                        value: 0.0,
                        curve: CurveType::SCurve,
                    },
                },
                Op::SetRoutingGain {
                    edge_id: fixture_id(60),
                    old_gain_db: None,
                    new_gain_db: Some(-3.0),
                },
                Op::ConnectRouting {
                    edge: RoutingEdge {
                        id: fixture_id(63),
                        source_node: lead_id,
                        destination_node: aux_id,
                        kind: RoutingKind::SendToAux,
                        gain_db: Some(-12.0),
                        source_lane: None,
                        dest_lane: None,
                    },
                },
            ],
            description: "AI 提案: 副歌加一层八度".to_owned(),
        },
    )
}

/// 默认样本目录：`<repo>/target/schema-samples`。
#[must_use]
pub fn default_out_dir() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
        || manifest_dir.join("..").join("..").join("target"),
        PathBuf::from,
    );
    target.join(SAMPLES_DIR_NAME)
}

/// `ops` 样本：`McpEdit` 来源（无 `proposal_id`；与 `ops.filled` 的 McpProposal 对照）。
#[must_use]
pub fn mcp_edit_stamped_op() -> StampedOp {
    let section_id = fixture_id(71);
    StampedOp::new(
        OpOrigin::McpEdit {
            agent_name: "yeban-agent".to_owned(),
        },
        SAMPLE_TIMESTAMP,
        Op::SetSection {
            section_id,
            old_section: None,
            new_section: SectionV3 {
                id: section_id,
                name: "McpEdit".to_owned(),
                start_tick: 0,
                end_tick: 7680,
                color: None,
            },
        },
    )
}

/// 把六份规范样本写到 `out_dir`，返回实际写出的文件路径（顺序固定）。
pub fn export_all(out_dir: &Path) -> Result<Vec<PathBuf>, SampleExportError> {
    std::fs::create_dir_all(out_dir)?;
    let written = vec![
        write_project(out_dir, PROJECT_DEFAULT_FILE, &default_project())?,
        write_project(out_dir, PROJECT_FILLED_FILE, &filled_project())?,
        write_project_json(
            out_dir,
            PROJECT_PHASE_ALIGN_FILE,
            &phase_align_project_json(),
        )?,
        write_stamped_op(out_dir, OPS_DEFAULT_FILE, &default_stamped_op())?,
        write_stamped_op(out_dir, OPS_FILLED_FILE, &filled_stamped_op())?,
        write_stamped_op(out_dir, OPS_MCP_EDIT_FILE, &mcp_edit_stamped_op())?,
    ];
    Ok(written)
}

/// 把六份规范样本写到 [`default_out_dir`]。
pub fn export_to_default_dir() -> Result<Vec<PathBuf>, SampleExportError> {
    export_all(&default_out_dir())
}

/// 校验并写出一个 JSON 形态的工程样本（`phase_align_project_json` 这类"含显式 null" 的样本）。
fn write_project_json(
    out_dir: &Path,
    file: &str,
    document: &serde_json::Value,
) -> Result<PathBuf, SampleExportError> {
    let project: YebanProjectV1 = serde_json::from_value(document.clone())?;
    project
        .check_readable()
        .map_err(|source| SampleExportError::InvalidProject {
            file: file.to_owned(),
            source,
        })?;
    project
        .validate()
        .map_err(|source| SampleExportError::InvalidProject {
            file: file.to_owned(),
            source,
        })?;
    write_json(out_dir, file, document)
}

/// 校验并写出一个工程样本。
fn write_project(
    out_dir: &Path,
    file: &str,
    document: &YebanProjectV1,
) -> Result<PathBuf, SampleExportError> {
    document
        .check_readable()
        .map_err(|source| SampleExportError::InvalidProject {
            file: file.to_owned(),
            source,
        })?;
    document
        .validate()
        .map_err(|source| SampleExportError::InvalidProject {
            file: file.to_owned(),
            source,
        })?;
    write_json(out_dir, file, document)
}

/// 校验并写出一个 `StampedOp` 样本。
fn write_stamped_op(
    out_dir: &Path,
    file: &str,
    stamped: &StampedOp,
) -> Result<PathBuf, SampleExportError> {
    check_op_envelope(stamped).map_err(|detail| SampleExportError::InvalidOpEnvelope {
        file: file.to_owned(),
        detail,
    })?;
    write_json(out_dir, file, stamped)
}

/// 检查 `StampedOp` 的 `op` 是"恰好一个变体键"的外部标签对象。
pub fn check_op_envelope(stamped: &StampedOp) -> Result<(), String> {
    let value = serde_json::to_value(&stamped.op).map_err(|error| error.to_string())?;
    let object = value
        .as_object()
        .ok_or_else(|| format!("op 必须是 JSON 对象, 实际 {}", json_kind(&value)))?;
    match object.len() {
        1 => {}
        other => return Err(format!("op 必须恰好有 1 个变体键, 实际 {other} 个")),
    }
    let (key, _) = object.iter().next().ok_or("op 不能为空对象")?;
    if key != stamped.op.name() {
        return Err(format!(
            "op 的 JSON 键 `{key}` 与 Op::name() `{}` 不一致",
            stamped.op.name()
        ));
    }
    Ok(())
}

/// JSON 值的类型名（用于错误信息）。
fn json_kind(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// 以"美化 JSON + 结尾换行"写出一个样本。
fn write_json<T: Serialize>(
    out_dir: &Path,
    file: &str,
    value: &T,
) -> Result<PathBuf, SampleExportError> {
    let mut json = serde_json::to_string_pretty(value)?;
    json.push('\n');
    let path = out_dir.join(file);
    std::fs::write(&path, json)?;
    Ok(path)
}

/// `[BASELINE-003]` 造一个含 `note_count` 个音符的工程，供 10 万音符帧率场景使用。
#[must_use]
pub fn project_with_notes(note_count: usize) -> YebanProjectV1 {
    let mut project = filled_project();
    let mut target: Option<&mut crate::project::ClipPoolEntry> = None;
    for entry in project.clip_pool.values_mut() {
        if entry.content.notes().is_some() {
            target = Some(entry);
            break;
        }
    }
    let clip = target.expect("filled_project 必须含至少一个 MIDI 片段");
    let notes = clip.content.notes_mut().expect("上面已判定该片段带音符");
    notes.clear();
    for i in 0..note_count {
        let id = EntityId::new();
        let start_tick = i as u64 * 240;
        let pitch = 36 + (i % 49) as u8;
        notes.insert(id, crate::music::MidiNote::new(id, start_tick, pitch, 240));
    }
    project
}

/// 相位对齐与逐件链字段齐全的工程（`project.phase-align.json` 的类型化来源）[T-FIX-2004534]。
#[must_use]
pub fn phase_align_project() -> YebanProjectV1 {
    let mut project = filled_project();
    let Some((_, lead)) = project
        .tracks
        .iter_mut()
        .find(|(_, track)| track.kind == TrackKind::Midi)
    else {
        panic!("filled_project() 必须含一条 MIDI 轨");
    };
    lead.delay_samples = Some(120);
    lead.invert_polarity = Some(true);
    lead.tune_offset_cents = Some(-31.8);
    lead.lane_chains = vec![LaneChainDef {
        keys: vec![36, 38],
        name: "hats".to_owned(),
        devices: Vec::new(),
        pan: Some(-0.25),
        gain_db: Some(-6.0),
        mute: false,
        solo: false,
    }];
    if let Some((_, placement)) = lead.clips.iter_mut().next() {
        placement.offset_samples = Some(-240);
    }
    project
}

/// `project.phase-align.json` 的 JSON 形态（`phase_align_project()` + 显式 `"channel": null`）。
#[must_use]
pub fn phase_align_project_json() -> serde_json::Value {
    let mut json =
        serde_json::to_value(phase_align_project()).expect("phase_align_project 必须可序列化");
    let notes = json
        .get_mut("clip_pool")
        .and_then(serde_json::Value::as_object_mut)
        .and_then(|pool| {
            pool.values_mut().find_map(|entry| {
                entry
                    .get_mut("content")
                    .and_then(|content| content.get_mut("Midi"))
                    .and_then(|midi| midi.get_mut("notes"))
            })
        })
        .and_then(serde_json::Value::as_object_mut)
        .expect("phase_align_project 必须含 Midi 音符");
    let first_note = notes.values_mut().next().expect("至少一个音符");
    first_note
        .as_object_mut()
        .expect("音符必须是对象")
        .insert("channel".to_owned(), serde_json::Value::Null);
    let round_tripped: YebanProjectV1 =
        serde_json::from_value(json.clone()).expect("含 channel:null 的样本必须可读");
    round_tripped
        .validate()
        .expect("含 channel:null 的样本必须通过 validate");
    json
}

/// **演示工程的夹具**：`src/scene.rs` 里原先那组硬编码常量的模型化形态。
#[must_use]
pub fn demo_project() -> YebanProjectV1 {
    use std::collections::BTreeMap;
    use std::str::FromStr as _;

    use crate::music::MidiNote;
    use crate::project::{ClipPoolEntry, LoopConfig, RoutingEdge, RoutingGraph, RoutingKind};

    let master_id = demo_id("M0");
    let track_ids: [EntityId; 6] = [
        demo_id("T1"),
        demo_id("T2"),
        demo_id("T3"),
        demo_id("T4"),
        demo_id("T5"),
        demo_id("T6"),
    ];
    let track_names = ["鼓", "贝斯", "铺底", "主音", "弦乐", "打击"];
    let track_volumes = [-3.2_f32, -6.0, -8.4, -4.8, -12.0, -10.6];
    let track_kinds = [
        TrackKind::Midi,
        TrackKind::Audio,
        TrackKind::Midi,
        TrackKind::Midi,
        TrackKind::Midi,
        TrackKind::Audio,
    ];
    let track_colors = [
        Some("#f7e6b0"),
        None,
        Some("#22aa88"),
        None,
        None,
        Some("#3366ff"),
    ];

    let midi_clip_id = demo_id("K1");
    let audio_clip_id = demo_id("K2");

    let kick_bytes = demo_kick_wav();
    let kick_hash = AssetHash::of_bytes(&kick_bytes);
    let kick_byte_len = u64::try_from(kick_bytes.len()).expect("WAV 字节数必然放得进 u64");

    let note_ids: [EntityId; 6] = [
        "01J8Z5Q0R7K3M9X2V4B6N8P1A2",
        "01J8Z5Q0R7K3M9X2V4B6N8P1A3",
        "01J8Z5Q0R7K3M9X2V4B6N8P1B0",
        "01J8Z5Q0R7K3M9X2V4B6N8P1C7",
        "01J8Z5Q0R7K3M9X2V4B6N8P1D4",
        "01J8Z5Q0R7K3M9X2V4B6N8P1E1",
    ]
    .map(|text| EntityId::from_str(text).expect("演示音符 ULID 必须合法"));

    let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
    for (index, note_id) in note_ids.into_iter().enumerate() {
        let pitch = [60_u8, 64, 67, 72, 74, 76][index];
        let start = 480 * u64::try_from(index).unwrap_or(0);
        notes.insert(note_id, MidiNote::new(note_id, start, pitch, 480));
    }

    let mut tracks: BTreeMap<EntityId, TrackV3> = BTreeMap::new();
    tracks.insert(master_id, master_track(master_id));
    for (slot, track_id) in track_ids.into_iter().enumerate() {
        tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: track_names[slot].to_owned(),
                kind: track_kinds[slot],
                volume_db: track_volumes[slot],
                pan: 0.0,
                pan_mode: crate::PanMode::StereoBalance,
                mute: false,
                solo: false,
                solo_safe: false,
                delay_samples: None,
                invert_polarity: None,
                tune_offset_cents: None,
                armed: None,
                input_channels: None,
                frozen: None,
                folder_id: None,
                folder_collapsed: None,
                color: track_colors[slot].map(str::to_owned),
                sampler: None,
                preset: None,
                midi_program: None,
                devices: demo_track_devices(slot),
                lane_chains: Vec::new(),
                macros: Vec::new(),
                automation_lanes: demo_automation_lanes(slot, track_id),
                clips: BTreeMap::new(),
            },
        );
    }

    let placements: [(EntityId, EntityId, usize, u64, u64); 3] = [
        (
            EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1F9").expect("剪辑 ULID 必须合法"),
            midi_clip_id,
            0,
            0,
            3840,
        ),
        (
            EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1G6").expect("剪辑 ULID 必须合法"),
            audio_clip_id,
            1,
            1920,
            960,
        ),
        (
            EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1H3").expect("剪辑 ULID 必须合法"),
            audio_clip_id,
            2,
            5760,
            3840,
        ),
    ];
    for (placement_id, clip_id, slot, start_tick, duration_ticks) in placements {
        if let Some(track) = tracks.get_mut(&track_ids[slot]) {
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick,
                    duration_ticks,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    solo: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
        }
    }

    let mut sections: BTreeMap<EntityId, SectionV3> = BTreeMap::new();
    // Align the 4 demo sections to the actual clip span (0..9600 ticks, 5.0 s at 120 BPM)
    // so there is zero silent tail beyond music end (ISS-MXVNF6OS-EBE311).
    for (slot, name) in ["Intro", "Verse", "Chorus", "Outro"]
        .into_iter()
        .enumerate()
    {
        let id = demo_id(["S1", "S2", "S3", "S4"][slot]);
        let start = 2400 * u64::try_from(slot).unwrap_or(0);
        sections.insert(
            id,
            SectionV3 {
                id,
                name: name.to_owned(),
                start_tick: start,
                end_tick: start + 2400,
                color: if slot == 0 {
                    Some("#22AA88".to_owned())
                } else {
                    None
                },
            },
        );
    }
    let mut scenes: BTreeMap<EntityId, SceneV3> = BTreeMap::new();
    for (slot, name) in ["Intro", "Verse", "Chorus", "Drop"].into_iter().enumerate() {
        let id = demo_id(["C1", "C2", "C3", "C4"][slot]);
        scenes.insert(
            id,
            SceneV3 {
                id,
                name: name.to_owned(),
                tempo: None,
                color: None,
                slots: Default::default(),
            },
        );
    }

    let mut edges: BTreeMap<EntityId, RoutingEdge> = BTreeMap::new();
    for (slot, track_id) in track_ids.into_iter().enumerate() {
        let edge_id = demo_id(["R1", "R2", "R3", "R4", "R5", "R6"][slot]);
        edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    let mut nodes = vec![master_id];
    nodes.extend(track_ids);

    let mut clip_pool: BTreeMap<EntityId, ClipPoolEntry> = BTreeMap::new();
    clip_pool.insert(
        midi_clip_id,
        ClipPoolEntry {
            id: midi_clip_id,
            name: "夜色铺底".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    clip_pool.insert(
        audio_clip_id,
        ClipPoolEntry {
            id: audio_clip_id,
            name: "909 鼓组".to_owned(),
            content: ClipContent::Audio {
                asset: kick_hash.clone(),
                gain_db: -1.5,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        },
    );

    YebanProjectV1 {
        title: "夜半 Yeban".to_owned(),
        author: "Yeban project contributors".to_owned(),
        license: Some("GPL-3.0-only".to_owned()),
        attribution: Some("Yeban project contributors".to_owned()),
        bpm: 120.0,
        id: demo_id("P0"),
        writer_version: SAMPLE_WRITER_VERSION.to_owned(),
        tracks,
        master_bus_track_id: master_id,
        routing_graph: RoutingGraph { nodes, edges },
        sections,
        scenes,
        clip_pool,
        assets: BTreeMap::from([(
            kick_hash.clone(),
            AssetMetadata {
                hash: kick_hash,
                original_path: "samples/909-kick.wav".to_owned(),
                byte_len: kick_byte_len,
                media_kind: MediaKind::Audio,
                license: "CC0-1.0".to_owned(),

                frames: None,
                sample_rate: None,
            },
        )]),
        ..YebanProjectV1::default()
    }
}

/// 演示工程（`--project-sample default`）那一脚 909 kick 的源帧数。
pub const DEMO_KICK_FRAMES: u32 = 24_000;

/// `filled_project()` 音频片段的源帧数：产物**恰好 44_100 字节**。
pub const FILLED_KICK_FRAMES: u32 = 11_014;

/// `default` 演示工程（[`demo_project`]）的**会话资产池字节**。
#[must_use]
pub fn demo_project_assets() -> Vec<(AssetHash, Vec<u8>)> {
    let bytes = demo_kick_wav();
    let hash = AssetHash::of_bytes(&bytes);
    vec![(hash, bytes)]
}

/// `filled` 样本（[`filled_project`]）的**会话资产池字节**。
#[must_use]
pub fn filled_project_assets() -> Vec<(AssetHash, Vec<u8>)> {
    let bytes = filled_kick_wav();
    let hash = AssetHash::of_bytes(&bytes);
    vec![(hash, bytes)]
}

/// 演示工程的 kick 字节（见 [`DEMO_KICK_FRAMES`]）。
fn demo_kick_wav() -> Vec<u8> {
    synthesized_kick_wav(DEMO_KICK_FRAMES)
}

/// `filled` 样本的 kick 字节（见 [`FILLED_KICK_FRAMES`]）。
fn filled_kick_wav() -> Vec<u8> {
    synthesized_kick_wav(FILLED_KICK_FRAMES)
}

/// 合成一脚 909 kick 的**真实 WAV 字节**（48 kHz / 16-bit / 立体声，RIFF-PCM）。
fn synthesized_kick_wav(frames: u32) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 48_000;
    const CHANNELS: u16 = 2;
    const BITS_PER_SAMPLE: u16 = 16;
    const RIFF_HEADER_BYTES: u32 = 44;
    /// 64 点正弦表，Q15（`sin(2πk/64) × 32767`，四舍五入）。
    const SINE_Q15: [i32; 64] = [
        0, 3212, 6393, 9512, 12539, 15446, 18204, 20787, 23170, 25329, 27245, 28898, 30273, 31356,
        32137, 32609, 32767, 32609, 32137, 31356, 30273, 28898, 27245, 25329, 23170, 20787, 18204,
        15446, 12539, 9512, 6393, 3212, 0, -3212, -6393, -9512, -12539, -15446, -18204, -20787,
        -23170, -25329, -27245, -28898, -30273, -31356, -32137, -32609, -32767, -32609, -32137,
        -31356, -30273, -28898, -27245, -25329, -23170, -20787, -18204, -15446, -12539, -9512,
        -6393, -3212,
    ];

    let bytes_per_sample = u32::from(BITS_PER_SAMPLE / 8);
    let data_bytes = frames * u32::from(CHANNELS) * bytes_per_sample;
    let mut wav = Vec::with_capacity(usize::try_from(RIFF_HEADER_BYTES + data_bytes).unwrap_or(0));
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    let byte_rate = SAMPLE_RATE * u32::from(CHANNELS) * bytes_per_sample;
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&(CHANNELS * (BITS_PER_SAMPLE / 8)).to_le_bytes());
    wav.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let total = u64::from(frames.max(1));
    let mut phase: u32 = 1 << 30;
    for index in 0..frames {
        let elapsed = u64::from(index);
        let frequency_q16 = 150 * 65_536 - ((150 - 42) * 65_536) * elapsed / total;
        let increment = frequency_q16 * (1_u64 << 32) / (65_536 * u64::from(SAMPLE_RATE));
        phase = phase.wrapping_add(u32::try_from(increment).unwrap_or(u32::MAX));
        let table_index = usize::try_from((phase >> 26) & 63).unwrap_or(0);
        let sine_q15 = i64::from(SINE_Q15[table_index]);
        let remaining = total - elapsed;
        let envelope_q15 = remaining * remaining * 32_767 / (total * total);
        let mixed_q15 = (sine_q15 * envelope_q15 as i64) >> 15;
        let sample = mixed_q15.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        for _ in 0..CHANNELS {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
    }
    wav
}

/// 演示工程的实体身份：`01J8Z5Q0R7K3M9X2V4B6N8P0` + 2 字符尾段。
#[must_use]
pub fn demo_id(tail: &str) -> EntityId {
    use std::str::FromStr as _;
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}"))
        .expect("演示夹具的 ULID 必须是合法 Crockford Base32")
}

/// 演示夹具的一个自动化采样点（身份与值一起给出，避免键/身份漂移）。
pub fn demo_point(
    tail: &str,
    tick: u64,
    value: f32,
    curve: crate::music::CurveType,
) -> (EntityId, crate::project::AutomationPoint) {
    let id = demo_id(tail);
    (
        id,
        crate::project::AutomationPoint {
            id,
            tick,
            value,
            curve,
        },
    )
}

/// 演示夹具的**设备链**：只有轨道 0（`鼓`）挂一个内部合成器。
#[must_use]
pub fn demo_track_devices(slot: usize) -> Vec<crate::project::DeviceDefinition> {
    if slot != 0 {
        return Vec::new();
    }
    vec![crate::project::DeviceDefinition {
        id: demo_id("D1"),
        name: "Yeban PolySynth".to_owned(),
        kind: crate::project::DeviceKind::InternalInstrument,
        bypassed: false,
        params: vec![crate::project::ParameterValue {
            name: "cutoff".to_owned(),
            value: 1200.0,
            unit: Some("Hz".to_owned()),
            param_id: None,
        }],
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }]
}

/// 演示夹具的**自动化泳道**（`line/app-automation-ui` 补的那一格）。
#[must_use]
pub fn demo_automation_lanes(
    slot: usize,
    track_id: EntityId,
) -> std::collections::BTreeMap<crate::project::AutomationTarget, crate::project::AutomationLane> {
    use crate::music::CurveType;
    use crate::project::{AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode};

    let mut lanes = std::collections::BTreeMap::new();
    let mut insert = |target: AutomationTarget,
                      points: Vec<(EntityId, AutomationPoint)>,
                      read_enabled: bool,
                      write_mode: AutomationWriteMode| {
        lanes.insert(
            target,
            AutomationLane {
                target,
                points: points.into_iter().collect(),
                read_enabled,
                write_mode,
                domain: None,
                bound_device_id: None,
            },
        );
    };
    match slot {
        0 => {
            insert(
                AutomationTarget::TrackVolume { track_id },
                vec![
                    demo_point("A1", 0, -3.2, CurveType::Linear),
                    demo_point("A2", 1920, -8.0, CurveType::Logarithmic),
                    demo_point("A3", 3840, -1.0, CurveType::Linear),
                ],
                true,
                AutomationWriteMode::Touch,
            );
            insert(
                AutomationTarget::DeviceParam {
                    track_id,
                    slot_index: 0,
                    param_index: 0,
                },
                vec![
                    demo_point("A4", 0, 200.0, CurveType::Exponential),
                    demo_point("A5", 960, 1200.0, CurveType::Linear),
                    demo_point("A6", 3840, 4000.0, CurveType::Linear),
                ],
                false,
                AutomationWriteMode::Off,
            );
        }
        1 => {
            insert(
                AutomationTarget::TrackPan { track_id },
                vec![
                    demo_point("A7", 0, -1.0, CurveType::Linear),
                    demo_point("A8", 960, 0.0, CurveType::SCurve),
                    demo_point("A9", 2880, 1.0, CurveType::Linear),
                ],
                true,
                AutomationWriteMode::Write,
            );
        }
        _ => {}
    }
    lanes
}
