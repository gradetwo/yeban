//! 规范样本导出（跨语言契约对账的**非测试**入口）[MUST-GATE-010, TEST-SPEC-005]。
//!
//! `scripts/gates/validate_schemas.py --samples-dir <dir>` 会把本模块导出的样本
//! 交给 **Python jsonschema** 逐份对账，而样本本身由 **Rust serde** 写出 ——
//! 两个独立实现互相钉住：serde 写的字节必须被契约接受，契约漂移或实现漂移任意一边都会变红。
//!
//! ## 为什么要有这个模块，而不是"测试的副作用"
//!
//! 样本曾只能靠 `#[test]` 的副作用产生。那让"导出失败"看起来像"测试通过"，
//! 也让 CI 必须靠跑测试来生成对账输入。现在 **同一份实现** 有两个入口：
//!
//! - `crates/yeban-model/examples/export_schema_samples.rs`（可执行，`--out <dir>`）；
//! - `crates/yeban-model/src/project.rs` 的 `export_schema_samples_to_target` 测试（本机门禁用）。
//!
//! 两者都调用 [`export_all`]，因此不存在"测试里那套"和"CI 里那套"两份实现。
//!
//! ## 命名的契约
//!
//! 文件名的前缀决定用哪份 schema（`scripts/gates/validate_schemas.py` 的 `SAMPLE_SCHEMA_MAP`）：
//!
//! | 文件 | schema |
//! | :--- | :--- |
//! | `project.default.json` / `project.filled.json` | `schemas/project.schema.json` |
//! | `project.phase-align.json` | `schemas/project.schema.json` |
//! | `ops.default.json` / `ops.filled.json` / `ops.mcp-edit.json` | `schemas/ops.schema.json` |
//!
//! 样本里刻意使用**确定性 ULID**（`fixture_id`）而不是 `EntityId::new()`：
//! 样本因此逐字节稳定，可以被 diff、被缓存、被 CI 断言"两次导出完全一致"。
//!
//! ## ⚠ 改本文件的样例内容 ⇒ 必须一并重钉下游引脚
//!
//! 本模块的样例字节是**下游引脚判据的输入**。改动 `filled_project()` / `demo_project()`
//! 的任何字段（尤其音频片段的 `asset` 哈希、`project.assets` 索引、`byte_len`）都会改变
//! `yeban-render` 导出的字节流 ⇒ 引脚判据必须**一并重钉**：
//!
//! - `als::tests::the_filled_project_als_byte_stream_is_pinned` —— 逐字节引脚
//!   （`ALS_FILLED_BYTES` ＋ `ALS_FILLED_SHA256`）：样例内容一变**就红**，这是**有意**的；
//! - `logic::tests::filled_project_bundle_is_byte_deterministic` 是**自比**（同一工程
//!   导出两遍），不会因样例内容变化而红 —— 但任何**新增**的 Logic 引脚常量同样要重钉。
//!
//! 重钉口径 = 第 298 条三件套：① 判据自报实测新值；② 常量改成该值；③ 常量旁写
//! "前→后 ＋ 原因"。⛔ 不许只改期望值而不写原因、⛔ 不许删判据、⛔ 不许把判据宽松成
//! "只比长度"或"只比自比"。
//!
//! 先例: `#142` 给 `filled_project()` 补了合成音频字节 ⇒ `#145` 把 `.als` 引脚从
//! 2909 字节 / `9219c074…` 重钉成 2908 字节 / `09e37ea6…`（见 `als.rs` 常量旁的"前→后"）。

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
    MIN_READER_VERSION, MacroMapping, MacroParameter, MediaKind, PanLaw, ParameterValue,
    ProjectAudioConfig, ProjectMetadata, RoutingEdge, RoutingGraph, RoutingKind, SCHEMA_VERSION,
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
///
/// 由 [`filled_project`] 派生（不改动 `filled_project` 本身的冻结字节），只改：首条
/// MIDI 轨的 `delay_samples` / `invert_polarity` / `tune_offset_cents`、一条
/// `lane_chains`、一条摆放的 `offset_samples`，以及首个音符的 `channel` 显式写 `null`
/// （`MidiNote::channel` 是 `Option<u8>`，写入器在 `None` 时省略本键，因此本文件的
/// `null` 由 [`phase_align_project_json`] 在 JSON 层注入——`serde` 读回时与缺省
/// 同义，但 schema 必须同样接受它 [T-FIX-2004534]）。
pub const PROJECT_PHASE_ALIGN_FILE: &str = "project.phase-align.json";

/// `ops` 样本：最小 `StampedOp` 信封。
pub const OPS_DEFAULT_FILE: &str = "ops.default.json";

/// `ops` 样本：最丰富 `StampedOp` 信封（`McpProposal` 来源 + 原子 `Batch`）。
pub const OPS_FILLED_FILE: &str = "ops.filled.json";

/// `ops` 样本：`McpEdit` 来源（MCP 直接编辑、**无提案身份**）。
///
/// 契约 `origin.oneOf[2]` 的独立承载样本；`ops.filled.json` 只覆盖
/// `McpProposal` 分支，Python 侧此前吃不到 `McpEdit` 字节。
pub const OPS_MCP_EDIT_FILE: &str = "ops.mcp-edit.json";

/// 样本里统一使用的时间戳（2025-10-05T00:00:00Z 附近的一个整数毫秒值）。
pub const SAMPLE_TIMESTAMP: u64 = 1_760_000_000_000;

/// 规范样本使用**稳定的包版本**，不跟随构建标识。
///
/// `project.default.json` / `project.filled.json` 的逐字节 SHA 被
/// `model_isolation` 冻结；若样本也写 `DEFAULT_WRITER_VERSION`，每换一个提交
/// （构建短 SHA 变）都会把冻结哈希打红。样本是 schema 夹具，不是“本次构建写出的
/// 工程”，因此这里保留 semver 基本形态；真实新建/导入工程仍用
/// [`crate::project::DEFAULT_WRITER_VERSION`]。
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
///
/// 用固定 ULID 而非 `EntityId::new()`，样本因此逐字节可复现。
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
///
/// ⭐ `#161`：`default_project()` 是"新建工程"（GUI 与 CLI 的 `--project-sample empty`）
/// 的**唯一来源**。它此前直接取 [`YebanProjectV1::default()`]（0 轨 ＋
/// `master_bus_track_id = nil`），而 `Op` 全集**没有**能写 `master_bus_track_id` 的变体
/// ⇒ 在新建出来的工程上建第一条音轨时，`bridge::track_create_ops` 只能依据
/// `TRACK_CREATE_NO_MASTER_REASON` 响亮拒绝 ⇒ 用户从空工程开不了头。
///
/// 修法（本单裁决的 B 方案）：让样本自带主总线 —— 与 `filled_project()` 的主总线
/// **同一个确定性身份** [`fixture_id`]`(1)`，因此 `model_isolation` 的递归键路径集合
/// **不新增**路径（那一份 union 已经包含 `tracks.<master-ulid>.*`），只有逐字节 JSON 变。
/// ⛔ 不新增 `Op`、⛔ 不改 `schemas/`：主总线是**工程出厂时就有**的骨架，不是一次可撤销编辑。
///
/// 留在 [`YebanProjectV1::default()`] 的 0 轨／nil 主总线形态**仍然合法**（`validate()`
/// 的 0 轨分支要求主总线身份为 nil），并被 `bridge` 的"没有主总线 ⇒ 响亮拒绝"判据用作
/// 反例夹具。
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
    // 主总线必须够得着（`validate()` 要求它出现在 `routing_graph.nodes` 里）。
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
            },
            ParameterValue {
                name: "resonance".to_owned(),
                value: 0.35,
                unit: Some("%".to_owned()),
            },
        ],
        // 非零延迟: 让 ARCH-PDC-001 的字段在规范样本里被真正覆盖 (0 表示"未上报")。
        // 32 采样点 = 内部合成器的块处理延迟, 会被关键路径分析用于插入延迟线。
        latency_samples: 32,
        plugin: None,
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
            // 规范样本刻意**显式**给出三个字段：它们都是"自动化泳道"规范形状的一部分
            // （读开关 / 写模式 / 取值域）。ADR-0001 D43 之后 `read_enabled` / `write_mode`
            // / `points` 是**必需**的（缺键即 `missing field`），只有 `domain` 是
            // `Option<T>` 语义默认。严格性判据见 `tests/no_compat.rs`。
            read_enabled: true,
            write_mode: AutomationWriteMode::Touch,
            domain: Some(AutomationValueDomain::new(-60.0, 12.0).expect("音量取值域端点必然有限")),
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

    // ⭐ 任务单 `#142`：音频片段必须引用**真实存在的字节**。字节在运行期合成
    // （⛔ 不入库二进制），哈希由 `AssetHash::of_bytes(&bytes)` 现算 ⇒
    // clip 的引用、`project.assets` 的键／内嵌哈希三者同源，不可能互相漂移。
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
            // ⚠ 刻意填非恒等值（1.25× 变速、+200 音分移调；均在值域内）：
            // `stretch_ratio` / `pitch_shift_cents` 在恒等值时 `skip_serializing_if`
            // 不落盘；若夹具里两键一次都不出现，schema_ratchet 方向 B′
            //（`reader_required_paths_are_frozen_debt_in_the_contract`）就无法判决
            // 这两条契约属性而报盲区红。另一处 Audio 夹具（demo_project 的 "909 鼓组"）
            // 保持恒等值，覆盖旧工程逐字节不变的情形。
            stretch_ratio: 1.25,
            pitch_shift_cents: 200.0,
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
        // 官方 filled 样本用于试听「第一轨 S」：Bass 不得预置 solo_safe，
        // 否则 UI 没有写入口（ADR-0049）时，用户点 Lead 的 S 仍能听见 Bass，
        // 看起来就像第一轨的 S 按钮失效。需要覆盖 solo_safe 的判据请另建夹具。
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

    // 侧链边（逐件＋侧链期 4 的 lane 端点）：lead 的 35 号 lane 组键控
    // bass 的 36 号 lane 组。契约把 source_lane / dest_lane 声明为可选
    // 属性，规范夹具必须真实落盘一处，否则 schema_ratchet 方向 B′ 在
    // 这两条路径上空转（该判据给出的修法一）。边身份取 64：60–62 为
    // 既有三边，63 已被 op 样本的 ConnectRouting 占用。方向取 lead→
    // bass：bridge 判据把首个非主总线轨（即 lead）钉为「初始无侧链」，
    // 键控 bass 不触碰该前提。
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
        schema_version: SCHEMA_VERSION,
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
        master_bus_track_id: master_id,
        routing_graph: RoutingGraph {
            // `nodes` 必须按身份升序：op 层的 `AddRoutingNode` 按字典序
            // 插入（ops.rs 的不变量「nodes 恒有序 ⇒ 增删互为逆且无需
            // 载荷」）。此前这里是 [lead, bass, aux, master]（master 最
            // 小却排末位），RemoveRoutingNode 的逆操作只能靠 partition_
            // point 在未分区序列上的落点巧合才逐字节还原；夹具新增侧链
            // 边改变了 MCP 判据的选点后即暴露。规范夹具带头守不变量。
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
                // ⭐ 与运行期合成的字节长度**同一个读数**（`#142`）；不再写一个
                // 没有字节支撑的手抄值。
                byte_len: asset_byte_len,
                media_kind: MediaKind::Audio,
                license: "CC0-1.0".to_owned(),

                frames: None,
                sample_rate: None,
            },
        )]),
        embedded_samples: BTreeMap::new(),
        // ⭐ 夹具**刻意不落盘**歌词时间轴（与 `track_order` 同一条纪律）：
        // 填进夹具会改变 `project.filled.json` 的冻结 sha256 与顶层键集。
        // 歌词时间轴的落盘形态由 `tests/lyrics.rs` 另行钉住。
        lyrics: Vec::new(),
        unknown_fields: BTreeMap::new(),
    }
}

/// `ops` 样本：最小信封 —— `UserUi` 来源 + 一个自足的 `SetSection`。
///
/// 该 `Op` **可以**直接作用在 [`default_project`] 上（新建一个段落），
/// 因此"默认样本"这一对是自洽的，有测试钉住。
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
///
/// 子操作**全部**可以按顺序作用在 [`filled_project`] 上，因此"填充样本"这一对也是自洽的：
/// 它同时演示了"外部标签对象形式的 origin"（ADR-0001 D13）与"批量的逆是一个批量"。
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
                        // 60/61/62 已被 `filled_project` 占用，这里必须用新的边身份。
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
///
/// 遵循 Cargo 的 `CARGO_TARGET_DIR`（若设置），否则用
/// `<crate>/../../target`（即工作区 target）。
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
///
/// 写之前先做 **Rust 侧结构校验**（工程样本 `validate()` + `check_readable()`，
/// op 样本检查"恰好一个变体键"），因此磁盘上永远不会出现一份连自己都不合法的样本。
///
/// # Errors
///
/// 目录创建/写入失败、序列化失败，或任一样本未通过结构校验。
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
///
/// # Errors
///
/// 同 [`export_all`]。
pub fn export_to_default_dir() -> Result<Vec<PathBuf>, SampleExportError> {
    export_all(&default_out_dir())
}

/// 校验并写出一个 JSON 形态的工程样本（`phase_align_project_json` 这类"含显式 null" 的样本）。
///
/// 与 [`write_project`] 同一条校验口径：读回 `YebanProjectV1`（`check_readable()` +
/// `validate()`），因此磁盘上永远不会出现一份连自己都不合法的样本。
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
///
/// `schemas/ops.schema.json` 的 `op.oneOf` 要求**恰好匹配一个**分支；
/// 由于每个分支都 `required` 一个互不相同的键，这在 JSON 层面等价于
/// "`op` 对象恰好有 1 个键，且键名就是变体名"。这里把这条语义落成 Rust 侧判据。
///
/// # Errors
///
/// 返回人话解释的错误描述。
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
///
/// **确定性**：音符 id 走 [`EntityId::new`]（Ulid 单调），所以两次调用的规范化 JSON 不一定逐字节相同 ——
/// 判据因此只断言"同一进程内音符数恰好为 `note_count`"与"两次调用的音符数一致"，
/// 而**不**谎称逐字节可复现（id 是本机生成的）。这条口径写在测试里，免得后来者误判。
#[must_use]
pub fn project_with_notes(note_count: usize) -> YebanProjectV1 {
    let mut project = filled_project();
    // 找一个带 MIDI 音符的 clip（`filled_project` 里 lead 轨必有）。
    // 用显式循环而不是 `find`：`Iterator::find` 会把 `&mut` 再套一层引用，
    // `entry.content.notes_mut()` 因此借不到可变（实测 E0596）。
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
        // 铺开在 4 小节网格上, 音高在 36..=84 之间循环, 力度交替。
        // 铺开在**长时轴**上：每 240 tick 一个音符 ⇒ 10 万音符跨 2400 万 tick。
        // 为什么必须这样（第 184 轮的发现）：早先写成 `(i % 3840) * 4`，10 万音符全挤在 3840 tick 内,
        // 在 120 tpp 下只有约 128 px 宽 ⇒ **视口裁剪一个都裁不掉**, 而"帧率"量到的是挤成一团的病态场景。
        // 真实滚动场景必须让音符在时间轴上铺开, 裁剪才有意义。
        let start_tick = i as u64 * 240;
        let pitch = 36 + (i % 49) as u8;
        notes.insert(id, crate::music::MidiNote::new(id, start_tick, pitch, 240));
    }
    project
}

/// 相位对齐与逐件链字段齐全的工程（`project.phase-align.json` 的类型化来源）[T-FIX-2004534]。
///
/// 由 [`filled_project`] 派生（**不改动** `filled_project` 本身的冻结字节）：首条
/// MIDI 轨（Lead）补上 `delay_samples = +120`、`invert_polarity = true`、
/// `tune_offset_cents = -31.8`（模型文档里的实测锚点）、一条 `lane_chains`
/// （GM 键 36/38、组名 `hats`、`pan = -0.25`、`gain_db = -6.0`），其首条摆放补上
/// `offset_samples = -240`。取值全部落在模型 `validate()` 的区间内。
///
/// `MidiNote::channel` 的显式 `null` 不在这里落盘（`None` 时写入器省略本键）——
/// 见 [`phase_align_project_json`]。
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
    }];
    if let Some((_, placement)) = lead.clips.iter_mut().next() {
        placement.offset_samples = Some(-240);
    }
    project
}

/// `project.phase-align.json` 的 JSON 形态（`phase_align_project()` + 显式 `"channel": null`）。
///
/// 先由类型化工程序列化，再把**首个** Midi 音符的 `channel` 显式写成 `null`，最后
/// 读回 `YebanProjectV1` 自证可读——导出的文件因此同时满足：serde 读回合法、
/// Python jsonschema 对 `schemas/project.schema.json` 校验通过（`export_all` 的
/// 对账口径）。显式 `null` 与缺省同义（`MidiNote::channel` 是 `Option<u8>`），
/// 但 schema 必须同样接受它，否则一份手写含 `null` 的合法工程会被门禁误杀。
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
    // 读回自证：显式 null 与缺省同义，读取器必须接受。
    let round_tripped: YebanProjectV1 =
        serde_json::from_value(json.clone()).expect("含 channel:null 的样本必须可读");
    round_tripped
        .validate()
        .expect("含 channel:null 的样本必须通过 validate");
    json
}

/// **演示工程的夹具**：`src/scene.rs` 里原先那组硬编码常量的模型化形态。
///
/// 它与 `scene::TRACK_NAMES` / `NOTE_ULIDS` / `CLIP_ULIDS` / `SECTION_NAMES` /
/// `SCENE_NAMES` / `FADER_DB_LABELS` **逐字对应**，并有判据钉住
/// （`demo_projection_reproduces_the_scene_constants`）。这样"演示数据"就不再是
/// 界面里的常量，而是**一个真正的 `YebanProjectV1`** —— 换成
/// [`crate::samples::filled_project`] 时走的是**同一条**代码路径。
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
    // 与 `scene::TRACK_NAMES` 逐字一致；顺序 = 身份升序（`BTreeMap` 迭代序）。
    let track_names = ["鼓", "贝斯", "铺底", "主音", "弦乐", "打击"];
    // 与 `scene::FADER_DB_LABELS` 逐字一致（模型是权威，界面标签由投影生成）。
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

    // ⭐ 任务单 `#142`：演示工程（`--project-sample default`）的音频片段引用
    // **运行期合成的真实字节**（⛔ 不入库二进制）。此前这里写的是
    // `AssetHash::of_bytes(b"yeban-demo-kick")` —— 一个 15 字节 ASCII 标签的
    // 摘要，全仓没有任何文件与之对应 ⇒ 出厂即静音（`#136` 的跳过行是正确报错）。
    let kick_bytes = demo_kick_wav();
    let kick_hash = AssetHash::of_bytes(&kick_bytes);
    let kick_byte_len = u64::try_from(kick_bytes.len()).expect("WAV 字节数必然放得进 u64");

    // 六个音符的身份与 `scene::NOTE_ULIDS` 逐字一致。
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
                // ⭐ T-FIX-1883：出厂演示工程**默认完整可听**（Wang 2026-11-18 口径：
                // 打开即成品听感）。solo/mute 门控会静音 909 鼓组所在轨 ⇒ 默认 export
                // 丢片段；需要门控行为的判据改用自建夹具，⛔ 不再把门控写进出厂样本。
                mute: false,
                solo: false,
                solo_safe: false,
                delay_samples: None,
                invert_polarity: None,
                tune_offset_cents: None,
                armed: None,
                frozen: None,
                folder_id: None,
                folder_collapsed: None,
                color: track_colors[slot].map(str::to_owned),
                sampler: None,
                preset: None,
                devices: demo_track_devices(slot),
                lane_chains: Vec::new(),
                macros: Vec::new(),
                automation_lanes: demo_automation_lanes(slot, track_id),
                clips: BTreeMap::new(),
            },
        );
    }

    // 三个剪辑摆放：身份与 `scene::CLIP_ULIDS` 逐字一致；一个 MIDI、两个音频。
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
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
        }
    }

    // 四个段落 / 四个场景，与 `scene::SECTION_NAMES` / `scene::SCENE_NAMES` 逐字一致。
    let mut sections: BTreeMap<EntityId, SectionV3> = BTreeMap::new();
    for (slot, name) in ["Intro", "Verse", "Chorus", "Outro"]
        .into_iter()
        .enumerate()
    {
        let id = demo_id(["S1", "S2", "S3", "S4"][slot]);
        let start = 7680 * u64::try_from(slot).unwrap_or(0);
        sections.insert(
            id,
            SectionV3 {
                id,
                name: name.to_owned(),
                start_tick: start,
                end_tick: start + 7680,
                // `if` 而不是 `bool::then(..)`：后者会被 `clippy::unnecessary_lazy_evaluations`
                // 盯上（本仓库在 test_port_adapter.rs 里已踩过一次同类）。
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

    // 路由：每条轨道 → 主总线（`RoutingGraph` 是声学连接的唯一真理源，红线见 MODEL-AST-004）。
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
        // ⭐ `#142`：素材索引与簇字节**同时**存在，且键／内嵌哈希都来自同一份字节
        // （`project.validate()` 的 `AssetKeyMismatch` 之外，判据再钉一次哈希自洽）。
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

// ---------------------------------------------------------------------------
// 内置样例的音频字节（任务单 `#142`）：运行期合成，⛔ 不入库二进制
// ---------------------------------------------------------------------------

/// 演示工程（`--project-sample default`）那一脚 909 kick 的源帧数。
///
/// 0.5 s @ 48 kHz = 120 BPM 的 1 拍 ⇒ 第一个音频摆放（960 tick）恰好被覆盖。
pub const DEMO_KICK_FRAMES: u32 = 24_000;

/// `filled_project()` 音频片段的源帧数：产物**恰好 44_100 字节**。
///
/// 计算：44 字节 RIFF 头 + 11_014 帧 × 2 声道 × 2 字节 = 44_100 字节 ——
/// 与 `filled_project()` 既有元数据里的 `byte_len` 同一口径（本单把它从手抄值
/// 换成从真实字节量出来的读数）。
pub const FILLED_KICK_FRAMES: u32 = 11_014;

/// `default` 演示工程（[`demo_project`]）的**会话资产池字节**。
///
/// 返回 `(AssetHash, WAV 字节)`；哈希由 [`AssetHash::of_bytes`] 从**同一份字节**
/// 现算 ⇒ 与 [`demo_project`] 的 `ClipContent::Audio { asset }` 和
/// `project.assets` 的键／内嵌哈希**同源**，不可能互相漂移。
///
/// ⛔ **不入库二进制**：每次调用现场合成（见 [`synthesized_kick_wav`] 的整数口径）。
/// 产品把这份返回值放进 `ProjectArchive.assets`（`crate::cli::Sample::assets()`）
/// ⇒ `UndoPort::replace_assets` / `--export-wav` 都拿到同一份字节。
#[must_use]
pub fn demo_project_assets() -> Vec<(AssetHash, Vec<u8>)> {
    let bytes = demo_kick_wav();
    let hash = AssetHash::of_bytes(&bytes);
    vec![(hash, bytes)]
}

/// `filled` 样本（[`filled_project`]）的**会话资产池字节**。
///
/// 口径与 [`demo_project_assets`] 逐条相同，只是字节长度取 [`FILLED_KICK_FRAMES`]。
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
///
/// ## 为什么在 `yeban-model` 里手写一个最小 WAV 写入器
///
/// 1. 本仓的 WAV 能力（`yeban_app::record_wav::record_frames`、
///    `yeban_render::wav::write_plain_wav`）都在**依赖本 crate 的上层** ——
///    依赖方向不允许本 crate 调它们；
/// 2. 硬边界要求**零新依赖**（`Cargo.lock` 不变）⇒ 不能为 96 KB 的夹具引入编码器；
/// 3. 硬边界禁止**入库二进制** ⇒ 只能在构造样例时现场生成。
///
/// ## 确定性（跨平台逐字节一致）
///
/// 全程只用整数：64 点正弦表（Q15）＋ 16.16 定点频率 ＋ 二次衰减包络。
/// 刻意**不用** `f32::sin` —— 它的末位会随平台 libm 漂移，而 `AssetHash` 会把
/// 那个漂移写进工程 JSON。
///
/// 音色：150 Hz → 42 Hz 的线性下滑 ＋ 二次衰减（0.5 s 版本听感接近 909 kick；
/// 短版本是同一合成器的 11_014 帧裁剪，仍非静音）。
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
    // 从四分之一周期起步 ⇒ 第一帧就是峰值（kick 的起音，不是从 0 爬升）。
    let mut phase: u32 = 1 << 30;
    for index in 0..frames {
        let elapsed = u64::from(index);
        // 16.16 定点：150 Hz 线性落到 42 Hz。
        let frequency_q16 = 150 * 65_536 - ((150 - 42) * 65_536) * elapsed / total;
        let increment = frequency_q16 * (1_u64 << 32) / (65_536 * u64::from(SAMPLE_RATE));
        phase = phase.wrapping_add(u32::try_from(increment).unwrap_or(u32::MAX));
        let table_index = usize::try_from((phase >> 26) & 63).unwrap_or(0);
        let sine_q15 = i64::from(SINE_Q15[table_index]);
        // 二次衰减包络（Q15）：尾帧自然归零，不留截断爆音。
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
///
/// 前缀与 `scene.rs` 里的演示 ULID 常量同族（`…N8Pxx`），尾段用另一段命名空间
/// （前导 `0`）以免与音符 / 剪辑常量相撞。
///
/// # Panics
///
/// 尾段不是合法 Crockford Base32 时 panic（常量错误属编程错误）。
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
///
/// 它存在的理由是**一条泳道的值域**：`AutomationTarget::DeviceParam` 是模型里唯一
/// "固有取值域不可知"（`nominal_domain() == None`）的目标，因此只有它能让"按曲线最值
/// 自适应纵轴"这条路径被真正执行到（见 `crate::automation` 的模块文档与判据 ③）。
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
        }],
        latency_samples: 0,
        plugin: None,
    }]
}

/// 演示夹具的**自动化泳道**（`line/app-automation-ui` 补的那一格）。
///
/// 三条泳道刻意覆盖三种不同的目标形状，让"人工看一下"也能分辨它们：
///
/// | 轨道 | 目标 | 单位 | 取值域 | 读 / 写 | 覆盖的口径 |
/// | :--- | :--- | :--- | :--- | :--- | :--- |
/// | 0（`鼓`） | `TrackVolume` | `dB` | **固有** `[-60, 12]` | 读开 / `Touch` | 轴来自目标、录制臂角标 |
/// | 0（`鼓`） | `DeviceParam(0, 0)` | `Native` | **自适应** `[200, 4000]` | **读关** / `Off` | 值域自适应 + 读关闭可区分 + 同轨多泳道等分 |
/// | 1（`贝斯`） | `TrackPan` | `Bipolar` | 固有 `[-1, 1]` | 读开 / `Write` | 双极单位、另一条轨道 |
///
/// 它们**不是**界面常量：`YebanProjectV1` 是唯一事实源，界面只读投影
/// （`demo_projection_reproduces_the_scene_constants` 钉住这一点）。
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 本 crate 的 `schemas/` 目录（`<crate>/../../schemas`）。
    fn schema_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("schemas")
            .join(name)
    }

    /// 读取 `schemas/ops.schema.json` 里 `op.oneOf[*].required[0]` 的键名集合。
    fn schema_op_variant_names() -> Vec<String> {
        let text = std::fs::read_to_string(schema_path("ops.schema.json")).expect("read schema");
        let schema: serde_json::Value = serde_json::from_str(&text).expect("schema json");
        schema["properties"]["op"]["oneOf"]
            .as_array()
            .expect("op.oneOf 必须是数组")
            .iter()
            .map(|branch| {
                branch["required"][0]
                    .as_str()
                    .expect("每个分支必须 required 一个变体键")
                    .to_owned()
            })
            .collect()
    }

    /// 读取 `schemas/ops.schema.json` 里 `origin.oneOf` 的**单元变体** enum。
    ///
    /// ⭐ **按 `enum` 键定位分支，⛔ 不按下标**：`origin.oneOf` 的分支**顺序**不是契约的一部分
    /// （历史实测：把 `McpEdit` 插到 `oneOf[0]` 会让按下标读的判据读到错的形状）。
    /// ⚠ **找不到带 `enum` 的分支 ⇒ `panic`**（第 41 条），⛔ 不许静默返回空表。
    fn schema_origin_unit_names() -> Vec<String> {
        let text = std::fs::read_to_string(schema_path("ops.schema.json")).expect("read schema");
        let schema: serde_json::Value = serde_json::from_str(&text).expect("schema json");
        let branches = schema["properties"]["origin"]["oneOf"]
            .as_array()
            .expect("origin.oneOf 必须是数组");
        assert!(
            !branches.is_empty(),
            "origin.oneOf 是空数组 ⇒ 契约损坏或路径变了（⛔ 不静默跳过）"
        );
        let branch = branches
            .iter()
            .find(|branch| branch["enum"].is_array())
            .expect("origin.oneOf 里必须有一个带 `enum` 的分支（单元变体）");
        branch["enum"]
            .as_array()
            .expect("带 `enum` 的分支必须是数组")
            .iter()
            .map(|name| name.as_str().expect("enum 元素是字符串").to_owned())
            .collect()
    }

    /// ⭐ T-FIX-1883：出厂演示工程默认**不带 mute/solo 门控**（用户打开即完整听感），
    /// 且 909 鼓组的音频摆放仍在（防"为了去门控把内容也删了"的假修复）。
    #[test]
    fn demo_project_has_no_factory_mute_or_solo_gate() {
        let project = demo_project();
        let gated: Vec<&str> = project
            .tracks
            .values()
            .filter(|track| track.kind != TrackKind::Master && (track.mute || track.solo))
            .map(|track| track.name.as_str())
            .collect();
        assert!(gated.is_empty(), "出厂样本不得带门控，实测: {gated:?}");
        let audio_clips: usize = project
            .clip_pool
            .values()
            .filter(|entry| matches!(entry.content, ClipContent::Audio { .. }))
            .count();
        assert_eq!(audio_clips, 1, "909 鼓组片段必须保留");
        let audio_placements: usize = project
            .tracks
            .values()
            .map(|track| {
                track
                    .clips
                    .values()
                    .filter(|placement| placement.clip_id == demo_id("K2"))
                    .count()
            })
            .sum();
        assert_eq!(audio_placements, 2, "两条 909 摆放都必须保留");
    }

    #[test]
    fn default_project_sample_is_legal() {
        let project = default_project();
        assert_eq!(project.validate(), Ok(()));
        assert_eq!(project.check_readable(), Ok(()));
        assert_eq!(project.schema_version, SCHEMA_VERSION);
        assert_eq!(project.writer_version, SAMPLE_WRITER_VERSION);
        assert_eq!(project.min_reader_version, MIN_READER_VERSION);
    }

    /// 写样本前必须过 `validate()`，不只是 `check_readable()`。
    ///
    /// 为什么需要：模块文档承诺"磁盘上永远不会出现一份连自己都不合法的样本"。
    /// 实测：把 `write_project` 里的 `document.validate()` 整段删掉时，全仓判据保持
    /// 全绿 —— 既有判据只喂合法样本，因此两条校验在那些输入上不可区分。这里喂一份
    /// **可读但不合法**的文档（`bpm = 0.0` 越出 20.0..=999.0），磁盘上不得出现它。
    #[test]
    fn write_project_refuses_a_readable_but_invalid_document() {
        let dir = std::env::temp_dir().join(format!("yeban-sample-invalid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let invalid = YebanProjectV1 {
            bpm: 0.0,
            ..default_project()
        };
        assert_eq!(
            invalid.check_readable(),
            Ok(()),
            "夹具必须**可读**，否则测的不是 validate()"
        );
        assert!(invalid.validate().is_err(), "夹具必须**不合法**");
        let error = write_project(&dir, "invalid.json", &invalid).expect_err("不合法样本必须被拒");
        assert!(
            matches!(error, SampleExportError::InvalidProject { .. }),
            "实际 {error:?}"
        );
        assert!(
            !dir.join("invalid.json").exists(),
            "被拒之后磁盘上不得出现该样本"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filled_project_sample_is_legal_and_rich() {
        let project = filled_project();
        assert_eq!(project.validate(), Ok(()), "{:?}", project.validate());
        assert_eq!(project.check_readable(), Ok(()));
        assert_eq!(project.tracks.len(), 4);
        assert_eq!(project.clip_pool.len(), 2);
        assert_eq!(project.routing_graph.edges.len(), 4);
        assert_eq!(project.sections.len(), 2);
        assert_eq!(project.scenes.len(), 1);
        assert_eq!(project.assets.len(), 1);
        // 样本必须覆盖表现力字段（它们落在不同音符上，因此分开断言）。
        let notes: Vec<&MidiNote> = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .flat_map(BTreeMap::values)
            .collect();
        assert!(!notes.is_empty(), "填充样本必须含 MIDI 音符");
        for field in ["probability", "ratchet", "micro_timing_ticks", "syllable"] {
            let present = notes.iter().any(|note| match field {
                "probability" => note.probability.is_some(),
                "ratchet" => note.ratchet.is_some(),
                "micro_timing_ticks" => note.micro_timing_ticks.is_some(),
                _ => note.syllable.is_some(),
            });
            assert!(present, "填充样本必须覆盖 `{field}`");
        }
    }

    /// T-FIX-2004534：相位对齐样本的类型化取值（JSON 形态的落盘断言见
    /// `tests/schema_ratchet.rs` 判据 ⑫；`channel: null` 的注入只存在于 JSON 层，
    /// 类型化工程里仍是 `None`，此处一并钉住）。
    #[test]
    fn phase_align_project_sample_carries_new_fields() {
        let project = phase_align_project();
        assert_eq!(project.validate(), Ok(()), "{:?}", project.validate());
        assert_eq!(project.check_readable(), Ok(()));
        let lead = project
            .tracks
            .values()
            .find(|track| track.kind == TrackKind::Midi)
            .expect("必须有一条 MIDI 轨");
        assert_eq!(lead.delay_samples, Some(120));
        assert_eq!(lead.invert_polarity, Some(true));
        assert_eq!(lead.tune_offset_cents, Some(-31.8));
        assert_eq!(lead.lane_chains.len(), 1);
        let chain = &lead.lane_chains[0];
        assert_eq!(chain.keys, vec![36, 38]);
        assert_eq!(chain.name, "hats");
        assert_eq!(chain.pan, Some(-0.25));
        assert_eq!(chain.gain_db, Some(-6.0));
        // 下界（`model_isolation` 的无下界 all/any 扫描要求）：空 clips 时
        // `.any(…)` 恒假，断言必须先钉住集合非空。
        assert!(!lead.clips.is_empty(), "Lead 轨必须有摆放");
        assert!(
            lead.clips
                .values()
                .any(|placement| placement.offset_samples == Some(-240)),
            "必须有一条摆放带 offset_samples = -240"
        );
        // 类型化层面的 channel 仍是 None（显式 null 只写进 JSON 样本）。
        let notes: Vec<&MidiNote> = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .flat_map(BTreeMap::values)
            .collect();
        assert!(!notes.is_empty(), "样本必须含 MIDI 音符");
        assert!(
            notes.iter().all(|note| note.channel.is_none()),
            "类型化样本的 channel 全是 None（null 只在 JSON 层注入）"
        );
        // JSON 形态：首个音符显式写出 null，且读回后与类型化工程一致。
        let json = phase_align_project_json();
        let null_channels = json
            .pointer("/clip_pool")
            .and_then(serde_json::Value::as_object)
            .map(|pool| {
                pool.values()
                    .filter_map(|entry| entry.pointer("/content/Midi/notes"))
                    .filter_map(serde_json::Value::as_object)
                    .flat_map(serde_json::Map::values)
                    .filter(|note| note.get("channel") == Some(&serde_json::Value::Null))
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(
            null_channels, 1,
            "JSON 样本必须恰好一个音符显式写出 channel:null"
        );
        let round_tripped: YebanProjectV1 =
            serde_json::from_value(json).expect("JSON 样本必须可读回");
        assert_eq!(round_tripped, project, "JSON 样本读回后必须等于类型化工程");
    }

    #[test]
    fn project_with_notes_has_exactly_the_requested_count() {
        // 判据: **恰好** 10 万个音符, 不是"大约"。
        let project = project_with_notes(100_000);
        let total: usize = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .map(std::collections::BTreeMap::len)
            .sum();
        assert_eq!(total, 100_000, "音符总数必须恰好等于请求值");
        // 跨度断言：铺在长时轴上（否则裁剪无从谈起, 见函数文档）。
        let span_ticks: u64 = 100_000 * 240;
        let max_start = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .flat_map(std::collections::BTreeMap::values)
            .map(|note| note.start_tick)
            .max()
            .expect("音符");
        assert!(
            max_start > span_ticks / 2,
            "音符必须铺在长时轴上: 最大 start_tick={max_start} 应超过 {}",
            span_ticks / 2
        );
        // 两次调用的音符数一致（id 由本机生成 ⇒ 不谎称逐字节可复现, 见函数文档）。
        let again: usize = project_with_notes(100_000)
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .map(std::collections::BTreeMap::len)
            .sum();
        assert_eq!(again, 100_000);
    }

    #[test]
    fn default_ops_sample_applies_to_the_default_project() {
        let mut project = default_project();
        default_stamped_op()
            .apply(&mut project)
            .expect("默认 op 必须能作用在默认工程上");
        assert_eq!(project.validate(), Ok(()));
        assert_eq!(project.sections.len(), 1);
    }

    #[test]
    fn filled_ops_sample_applies_to_the_filled_project() {
        let mut project = filled_project();
        filled_stamped_op()
            .apply(&mut project)
            .expect("填充 op 必须能作用在填充工程上");
        assert_eq!(project.validate(), Ok(()));
        assert_eq!(
            project.routing_graph.edges.len(),
            5,
            "样例里的 ConnectRouting 必须生效"
        );
        // 撤销必须精确还原：样本对本身就是一组可逆的领域操作。
        filled_stamped_op()
            .apply_inverse(&mut project)
            .expect("填充 op 必须可逆");
        assert_eq!(project, filled_project());
    }

    #[test]
    fn ops_samples_match_the_ops_contract_variant_list() {
        let contract: Vec<String> = schema_op_variant_names();
        // ⚠ **计数不写死**（负责人 2026-10-14 授权：纯计数类断言放开、功能优先）。
        // 集合相等由 `every_op_variant_is_declared_in_the_contract` 保证；这里只防空。
        assert!(
            !contract.is_empty(),
            "ops.schema.json 的 op.oneOf 解析出 0 个变体 ⇒ 解析失灵或契约损坏"
        );
        for stamped in [default_stamped_op(), filled_stamped_op()] {
            check_op_envelope(&stamped).expect("op 信封必须合法");
            let key = stamped.op.name().to_owned();
            assert!(
                contract.contains(&key),
                "样本里的 `{key}` 不在 ops.schema.json 的变体清单中"
            );
        }
    }

    #[test]
    fn ops_origin_shapes_match_the_origin_one_of() {
        let unit_names = schema_origin_unit_names();
        assert_eq!(unit_names.len(), 6);

        // 单元变体：纯字符串，且必须出现在契约的 enum 里。
        let default_origin =
            serde_json::to_value(&default_stamped_op().origin).expect("serialize origin");
        let as_str = default_origin.as_str().expect("单元变体必须序列化为字符串");
        assert!(unit_names.contains(&as_str.to_owned()));

        // McpProposal：外部标签对象，且**只**带 McpProposal 一个键。
        let origin = serde_json::to_value(&filled_stamped_op().origin).expect("serialize origin");
        let object = origin.as_object().expect("McpProposal 必须是对象");
        assert_eq!(object.len(), 1);
        let proposal = object
            .get("McpProposal")
            .and_then(serde_json::Value::as_object)
            .expect("McpProposal 是对象");
        for key in ["proposal_id", "agent_name"] {
            assert!(proposal.contains_key(key), "McpProposal 缺键 {key}");
        }
    }

    #[test]
    fn every_unit_origin_variant_is_in_the_contract_enum() {
        let contract = schema_origin_unit_names();
        for origin in [
            OpOrigin::UserUi,
            OpOrigin::MidiInput,
            OpOrigin::UndoRedo,
            OpOrigin::AutomationRecord,
            OpOrigin::Import,
            OpOrigin::Migration,
        ] {
            let value = serde_json::to_value(&origin).expect("serialize origin");
            let name = value.as_str().expect("单元变体必须是字符串").to_owned();
            assert!(contract.contains(&name), "`{name}` 不在契约 enum 中");
            let back: OpOrigin = serde_json::from_value(value).expect("deserialize origin");
            assert_eq!(back, origin);
        }
    }

    #[test]
    fn export_all_writes_six_byte_stable_samples() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-model-schema-samples-test-{}",
            std::process::id()
        ));
        let written = export_all(&dir).expect("导出样本");
        assert_eq!(written.len(), 6, "必须写出 6 份样本: {written:?}");
        let names: Vec<String> = written
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                PROJECT_DEFAULT_FILE.to_owned(),
                PROJECT_FILLED_FILE.to_owned(),
                PROJECT_PHASE_ALIGN_FILE.to_owned(),
                OPS_DEFAULT_FILE.to_owned(),
                OPS_FILLED_FILE.to_owned(),
                OPS_MCP_EDIT_FILE.to_owned(),
            ]
        );

        let before: Vec<String> = written
            .iter()
            .map(|path| std::fs::read_to_string(path).expect("read sample"))
            .collect();
        let again = export_all(&dir).expect("再次导出样本");
        let after: Vec<String> = again
            .iter()
            .map(|path| std::fs::read_to_string(path).expect("read sample"))
            .collect();
        assert_eq!(before, after, "样本导出必须逐字节稳定");

        // 每份样本都必须以换行结尾（便于 git diff 与文本工具）。
        for content in &before {
            assert!(content.ends_with('\n'));
        }
        std::fs::remove_dir_all(&dir).expect("清理样本导出目录");
    }

    /// ⭐ 任务单 `#142` 的**出厂判据**：每个内置样例里，每条 `ClipContent::Audio` 的
    /// `AssetHash` 都必须在 `project.assets` 里有元数据、且在样例资产池里有**真实字节**；
    /// 字节的 `AssetHash::of_bytes` 必须**等于**被引用的哈希（判据 4 的模型侧一半）。
    ///
    /// 数的是：样例数（3）× 每条音频片段 1 次检查 ⇒ 缺失元数据数 / 缺失字节数。
    /// 此前 `default` 引用 `of_bytes(b"yeban-demo-kick")`（没有任何文件的 ASCII 标签）、
    /// `filled` 有元数据但池里没有字节 —— 两个样例都会让"缺失字节"变成 1，不是 0。
    #[test]
    fn every_builtin_sample_audio_reference_has_metadata_and_bytes() {
        let samples = [
            ("default", demo_project(), demo_project_assets()),
            ("filled", filled_project(), filled_project_assets()),
            ("empty", default_project(), Vec::new()),
        ];
        let mut sample_count = 0_usize;
        let mut clip_count = 0_usize;
        let mut missing_metadata = 0_usize;
        let mut missing_bytes = 0_usize;
        for (name, project, pool) in samples {
            sample_count += 1;
            assert_eq!(project.validate(), Ok(()), "{name}: 样例必须合法");
            for entry in project.clip_pool.values() {
                let ClipContent::Audio { asset, .. } = &entry.content else {
                    continue;
                };
                clip_count += 1;
                match project.assets.get(asset) {
                    Some(metadata) => assert_eq!(
                        &metadata.hash, asset,
                        "{name}: `project.assets` 的内嵌哈希必须等于键"
                    ),
                    None => missing_metadata += 1,
                }
                match pool.iter().find(|(hash, _)| hash == asset) {
                    Some((hash, bytes)) => {
                        assert_eq!(
                            &AssetHash::of_bytes(bytes),
                            hash,
                            "{name}: 池里字节的 SHA-256 必须等于 clip 引用的哈希"
                        );
                        if let Some(metadata) = project.assets.get(asset) {
                            assert_eq!(
                                u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                                metadata.byte_len,
                                "{name}: `byte_len` 必须等于真实字节数（⛔ 手抄值）"
                            );
                        }
                    }
                    None => missing_bytes += 1,
                }
            }
        }
        println!(
            "[#142/factory] samples={sample_count} audio-clips={clip_count} \
             missing-metadata={missing_metadata} missing-bytes={missing_bytes}"
        );
        assert_eq!(missing_metadata, 0, "出厂样例不得引用没有元数据的素材");
        assert_eq!(missing_bytes, 0, "出厂样例不得引用没有字节的素材");
        assert_eq!(
            (sample_count, clip_count),
            (3, 2),
            "内置样例数 / 音频片段数（default 1 + filled 1 + empty 0）"
        );
    }

    #[test]
    fn default_out_dir_is_the_workspace_target() {
        let dir = default_out_dir();
        assert!(
            dir.ends_with(SAMPLES_DIR_NAME),
            "默认样本目录必须以 {SAMPLES_DIR_NAME} 结尾: {}",
            dir.display()
        );
    }

    /// `default_stamped_op()` 的载荷必须被**逐字段**钉住。
    ///
    /// 为什么需要（第六轮注入实测）：把 `end_tick: 7680` 改成 `7681` 时全仓判据保持全绿。
    /// 原因是 `ops.default.json` / `ops.filled.json` **没有**冻结哈希 ——
    /// `crates/yeban-model/tests/model_isolation.rs` 的逐字节样本表只覆盖
    /// `project.default.json` / `project.filled.json`，而
    /// `export_all_writes_five_byte_stable_samples` 只比较"两次导出相等"。
    /// 于是发布用的 ops 样本内容**只有这一条判据看着**。
    #[test]
    fn the_default_op_sample_payload_is_frozen_field_by_field() {
        let stamped = default_stamped_op();
        assert_eq!(stamped.timestamp, 1_760_000_000_000);
        let Op::SetSection {
            section_id,
            old_section,
            new_section,
        } = stamped.op
        else {
            panic!("默认样本的变体必须是 SetSection");
        };
        assert_eq!(section_id, fixture_id(70));
        assert_eq!(old_section, None);
        assert_eq!(new_section.id, fixture_id(70));
        assert_eq!(new_section.name, "Intro");
        assert_eq!(new_section.start_tick, 0);
        assert_eq!(new_section.end_tick, 7680);
        assert_eq!(new_section.color.as_deref(), Some("#22AA88"));
    }
}
