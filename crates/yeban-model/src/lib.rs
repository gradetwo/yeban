//! # yeban-model — 夜半权威工程数据模型

#![forbid(unsafe_code)]

/// 「一小时母带」上限（秒）：GUI 导出时长格播种、MCP 渲染帧数闸门与录制
pub const MAX_MASTER_SECONDS: f64 = 3_600.0;

/// 单次离线渲染/导出的帧数上限（1 小时 @ 48 kHz）：GUI 导出、CLI 导出、
/// 预检与所有渲染入口共用这一处定义，不得在别处重复公式。
pub const MAX_RENDER_FRAMES: u64 = (48_000.0 * MAX_MASTER_SECONDS) as u64;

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

pub mod articulation;
pub mod asset_audit;
pub mod automation;
pub mod automation_clipboard;
pub mod bar_grid;
pub mod beat_import;
pub mod builtin_instrument;
pub mod clip_fade;
pub mod clip_ops;
pub mod color;
pub mod commit;
pub mod container;
pub mod display_name;
pub mod drums;
pub mod effect_defaults;
pub mod error;
pub mod history_label;
pub mod ids;
pub mod local_config;
pub mod loop_plan;
pub mod lyrics;
pub mod migration;
pub mod music;
pub mod note_ops;
pub mod note_plan;
pub mod ops;
pub mod path_limits;
pub mod preset;
pub mod project;
pub mod render_range;
pub mod sample_pak;
pub mod sampler_path;
pub mod samples;
pub mod session;
pub mod song_overview;
pub mod time_math;

pub use automation::{CompiledAutomationLane, NOMINAL_GAIN_MAX_DB, NOMINAL_GAIN_MIN_DB};
pub use bar_grid::{BarGrid, BarPosition, BarSegment};
pub use commit::{
    ANONYMOUS_BRANCH_PREFIX, BranchHead, Commit, CommitDraft, CommitGraph, CommitGraphError,
    DEFAULT_MAX_COMMITS, HistoryDagError, HistoryStats, SNAPSHOT_INTERVAL, UndoCursor,
    decode_history_dag, encode_history_dag, snapshot_due_at_depth,
};
pub use container::{
    ContainerArchive, ContainerEntry, ContainerError, ContainerLimits, DOCUMENT_FORMAT,
    ProjectArchive, ProjectStorageMode, TEMP_INFIX, VersionTooNewKind, resolve_lightweight_assets,
    resolve_lightweight_assets_in_place, write_project_container_borrowed_with_mode,
    write_project_container_with_mode,
};
pub use error::ModelError;
pub use history_label::{HistoryLabel, history_label_for_message, history_label_keys};
/// 工作区统一默认采样率（Hz，单一事实源，与 960 PPQ 配套）。
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 48_000;
/// 工作区统一默认采样率（`f64` 形式）。
pub const DEFAULT_SAMPLE_RATE_F64: f64 = 48_000.0;

pub use ids::{AssetHash, AssetHasher, ContentHash, EntityId, PPQ, ULID_TEXT_LEN};
pub use local_config::{
    AudioPortBinding, DEFAULT_SECRET_BACKEND, EditorRole, ExternalEditor, KNOWN_SECRET_BACKENDS,
    KeyringSecretStore, LOCAL_CONFIG_DIR_NAME, LOCAL_CONFIG_FILE_NAME, LOCAL_CONFIG_VERSION,
    LocalConfigError, LocalMachineConfig, MAX_SECRET_REF_LEN, SecretMaterial, SecretRef,
    SecretStore, SecretStoreError, UnavailableSecretStore, load_default, secret_store_for,
};
pub use loop_plan::LoopRepeat;
pub use migration::{
    AuxChainMigrationPlan, AuxChainMigrationReport, AuxChainMigrationStep, ExportEndConfig,
    ExportEndMode, ExportEndPlan, suggested_fix_for_routing_mismatch,
};
pub use music::{CurveType, MidiNote, SlideConfig};
pub use ops::{Op, OpOrigin, StampedOp};
pub use preset::{
    EMBEDDED_USER_PRESET_PREFIX, FACTORY_PRESET_IDS, FACTORY_PRESETS_DIR, PRESET_FORMAT_VERSION,
    PRESET_MAX_BYTES, Preset, PresetError, PresetMix, PresetScope, PresetSend, TrackPresetSnapshot,
    TrackPresetState, default_preset_id_for_instrument, embedded_entry_name, instrument_sfz_path,
    is_factory_preset, preset_id_from_embedded_entry, slug_for_sfz_path, strip_param_pairs,
    user_home_dir, user_preset_library_dir, validate_preset_id,
};
pub use project::{
    AssetMetadata, AudioClipTransform, AutomationLane, AutomationPoint, AutomationTarget,
    AutomationUnit, AutomationValueDomain, AutomationWriteMode, BitDepth, BlockSize,
    CD_SAMPLE_RATE_HZ, ChordMarker, ClipContent, ClipPlacement, ClipPoolEntry, CompRegion,
    DeviceDefinition, DeviceKind, DuplicatePlacementCueNumberGroup, KeySignature,
    LANE_CHAIN_GAIN_DB_MAX, LANE_CHAIN_GAIN_DB_MIN, LaneChainDef, LaunchQuantization, LoopConfig,
    MAX_LANE_CHAINS_PER_TRACK, MIN_READER_VERSION, MacroMapping, MacroParameter, MediaKind,
    ModRoute, ModSource, ModWaveform, PROJECT_SCHEMA_VERSION, PanLaw, PanMode, ParameterValue,
    PlacementCue, PlaybackMarker, PluginBinding, ProjectAudioConfig, ProjectMetadata,
    READER_SCHEMA_VERSION, RoutingEdge, RoutingGraph, RoutingKind, SampleRate, SamplerBinding,
    SceneV3, SectionV3, TakeGroup, TakeSegment, TimeSignature, TrackKind, TrackV3, TransportConfig,
    YebanProjectV1, now_unix_ms, validate_lane_chains,
};
pub use sample_pak::{
    HttpRangeSlice, SamplePakBuilder, SamplePakChunk, SamplePakEntry, SamplePakError,
    SamplePakIndex, SamplePakReader, SamplePakSliceView,
};
pub use samples::{SampleExportError, export_all, export_to_default_dir};
pub use session::{
    HandoffDisposition, PlaybackOwner, PluginProcess, SessionRuntimeState, SessionStateError,
    TaskId, TaskKind, TaskProgress, WindowId,
};
pub use time_math::{TempoMap, frames_to_ticks_ceil};
