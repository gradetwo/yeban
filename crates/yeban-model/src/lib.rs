//! # yeban-model — 夜半权威工程数据模型
//!
//! 本 crate 是夜半 (Yeban) 的**唯一权威状态源**：960 PPQ 整数时钟、`EntityId` 身份体系、
//! 全部 `BTreeMap` 确定性集合的持久化 AST、领域操作日志 (Ops Log) 与 Commit DAG。
//!
//! ## 规范来源 (Normative sources of truth)
//!
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §2 (核心数据模型 `MODEL-*`)、§6 (Ops Log / Commit DAG)
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5 (`.yeban` 容器, 原子保存, `.yeban.lock`)
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` ROAD-M1-001 … ROAD-M1-006
//! - `AGENTS.md` §2 红线 3/4/8、§3 DoD
//!
//! ## 硬性约束 (Hard constraints, 违反即一票否决)
//!
//! 1. **零 GUI 依赖** [ARCH-TOP-003]: 本 crate 及其下游 `yeban-dsp` / `yeban-theory` /
//!    `yeban-render` / `yeban-engine` / `yeban-sfz` / `yeban-decode` 永不引入
//!    slint / winit / OpenGL / Qt 依赖。由 `scripts/guards/policy_check.py` 机械校验。
//! 2. **确定性状态** [MODEL-AST-003]: 持久化 AST 实体集合严禁 `HashMap` / `HashSet`，
//!    一律 `BTreeMap`，以保障跨进程、跨重启的迭代顺序一致。
//! 3. **内存安全** [AGENTS.md §2 红线 8]: 本 crate `#![forbid(unsafe_code)]`。
//! 4. **三层状态物理隔离** [MODEL-ISO-001]: 持久化文档
//!    ([`project::YebanProjectV1`])、会话运行态 ([`session::SessionRuntimeState`])、
//!    本机配置 ([`local_config::LocalMachineConfig`]) 三者**必须**放在三个模块里、
//!    永不互相嵌套。会话态刻意**不实现** `Serialize`（"严禁持久化存入 Commit"是
//!    类型层事实，不是注释）；本机配置落在工程之外（`~/.yeban/config.json`，`0600`），
//!    凭据只以 [`local_config::SecretRef`] 指针形式出现。常驻判据见
//!    `crates/yeban-model/tests/model_isolation.rs`。
//!
//! ## 版本
//!
//! 文案档 schema 版本从 `1` 开始：原 Groove v3 编号体系已在
//! `docs/adr/ADR-0001-workspace-topology-and-version-pinning.md` 中重基设为
//! `v0.0.1` 起步 / `v1.0.0` 首发，且历史上从未发布过任何 `schema_version = 2|3` 文档。

#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// 「一小时母带」上限（秒）：GUI 导出时长格播种、MCP 渲染帧数闸门与录制
/// 秒数闸门共用的唯一定义（T-FIX-512）。
///
/// 帧数上限由本常量按 48 kHz 派生（`48_000 × MAX_MASTER_SECONDS`），既有
/// 数值与语义逐字不变：3600 秒 / 172_800_000 帧 @48 kHz。⛔ 不在下游
/// crate 再写第二份常量。
pub const MAX_MASTER_SECONDS: f64 = 3_600.0;

#[allow(unused_macros)]
macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_return {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    ($res:expr, $ret:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

pub mod automation;
pub mod bar_grid;
pub mod beat_import;
pub mod builtin_instrument;
pub mod clip_fade;
pub mod clip_ops;
pub mod commit;
pub mod container;
pub mod drums;
pub mod error;
pub mod ids;
pub mod local_config;
pub mod loop_plan;
pub mod lyrics;
pub mod music;
pub mod note_plan;
pub mod ops;
pub mod preset;
pub mod project;
pub mod sampler_path;
pub mod samples;
pub mod session;
pub mod song_overview;
pub mod time_math;

pub use automation::{NOMINAL_GAIN_MAX_DB, NOMINAL_GAIN_MIN_DB};
pub use bar_grid::{BarGrid, BarPosition, BarSegment};
pub use commit::{
    ANONYMOUS_BRANCH_PREFIX, BranchHead, Commit, CommitDraft, CommitGraph, CommitGraphError,
    DEFAULT_MAX_COMMITS, HistoryDagError, HistoryStats, SNAPSHOT_INTERVAL, UndoCursor,
    decode_history_dag, encode_history_dag, snapshot_due_at_depth,
};
pub use container::{
    ContainerArchive, ContainerEntry, ContainerError, ContainerLimits, ProjectArchive,
    VersionTooNewKind,
};
pub use error::ModelError;
pub use ids::{AssetHash, AssetHasher, ContentHash, EntityId, PPQ, ULID_TEXT_LEN};
pub use local_config::{
    AudioPortBinding, DEFAULT_SECRET_BACKEND, EditorRole, ExternalEditor, KNOWN_SECRET_BACKENDS,
    KeyringSecretStore, LOCAL_CONFIG_DIR_NAME, LOCAL_CONFIG_FILE_NAME, LOCAL_CONFIG_VERSION,
    LocalConfigError, LocalMachineConfig, MAX_SECRET_REF_LEN, SecretMaterial, SecretRef,
    SecretStore, SecretStoreError, UnavailableSecretStore, load_default, secret_store_for,
};
pub use loop_plan::LoopRepeat;
pub use music::{CurveType, MidiNote, SlideConfig};
pub use ops::{Op, OpOrigin, StampedOp};
pub use preset::{
    EMBEDDED_USER_PRESET_PREFIX, FACTORY_PRESET_IDS, FACTORY_PRESETS_DIR, PRESET_FORMAT_VERSION,
    PRESET_MAX_BYTES, Preset, PresetError, PresetScope, PresetSend, TrackPresetSnapshot,
    TrackPresetState, default_preset_id_for_instrument, embedded_entry_name, instrument_sfz_path,
    is_factory_preset, preset_id_from_embedded_entry, slug_for_sfz_path, strip_param_pairs,
    user_home_dir, user_preset_library_dir, validate_preset_id,
};
pub use project::{
    AssetMetadata, AudioClipTransform, AutomationLane, AutomationPoint, AutomationTarget,
    AutomationUnit, AutomationValueDomain, AutomationWriteMode, BitDepth, BlockSize, ClipContent,
    ClipPlacement, ClipPoolEntry, CompRegion, DeviceDefinition, DeviceKind, KeySignature,
    LANE_CHAIN_GAIN_DB_MAX, LANE_CHAIN_GAIN_DB_MIN, LaneChainDef, LaunchQuantization, LoopConfig,
    MAX_LANE_CHAINS_PER_TRACK, MIN_READER_VERSION, MacroMapping, MacroParameter, MediaKind, PanLaw,
    ParameterValue, PlaybackMarker, PluginBinding, ProjectAudioConfig, ProjectMetadata,
    READER_SCHEMA_VERSION, RoutingEdge, RoutingGraph, RoutingKind, SCHEMA_VERSION, SampleRate,
    SamplerBinding, SceneV3, SectionV3, TakeGroup, TakeSegment, TimeSignature, TrackKind, TrackV3,
    TransportConfig, YebanProjectV1, now_unix_ms, validate_lane_chains,
};
pub use samples::{SampleExportError, export_all, export_to_default_dir};
pub use session::{
    HandoffDisposition, PlaybackOwner, PluginProcess, SessionRuntimeState, SessionStateError,
    TaskId, TaskKind, TaskProgress, WindowId,
};
pub use time_math::{TempoMap, frames_to_ticks_ceil};
