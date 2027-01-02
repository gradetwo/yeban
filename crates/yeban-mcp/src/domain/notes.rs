//! `yeban_edit_notes` 的 `NoteOp` → [`Op`] 编译 [MCP-TOOL-006]。

//! ## 设备链形态（`ops[].kind == "insertDevice"` / `"removeDevice"`）

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr as _;

use serde_json::{Map, Value};

use yeban_model::clip_ops::{
    ChordStaggerParams, StaggerDirection, VelocityShapeParams, quantize_micro_timing,
    quantize_tick_with_swing, shape_velocities, stagger_micro_offsets,
};
use yeban_model::display_name::{
    has_visible_base, is_invisible_or_control, normalize_display_name,
};
use yeban_model::ids::bounded_echo;
use yeban_model::music::{
    MICRO_TIMING_MAX_ABS, MIDI_CHANNEL_MAX, MIDI_PITCH_MAX, MIDI_VELOCITY_MAX,
    NOTE_DETUNE_CENTS_MAX_ABS, PITCH_BEND_CENTS_MAX_ABS, PROBABILITY_MAX, PROBABILITY_MIN,
    RATCHET_MAX, RATCHET_MIN,
};
use yeban_model::{
    AssetHash, AutomationLane, AutomationPoint, AutomationTarget, AutomationValueDomain,
    AutomationWriteMode, ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind,
    EntityId, KeySignature, LaunchQuantization, LoopConfig, MidiNote, Op, ParameterValue,
    RoutingEdge, RoutingKind, SamplerBinding, SceneV3, SectionV3, SlideConfig, TimeSignature,
    TrackKind, TrackV3, TransportConfig, YebanProjectV1,
};
use yeban_render::inserts::{UnresolvedReason, resolve_device_param};

use super::error::{
    Fault, MAX_ECHO_LIST_ITEMS, bounded_echo_items, bounded_echo_text, bounded_echo_value,
    bounded_value_echo, from_model,
};
use super::extension_pure::LaneKind;
use super::humanize::{self, HumanizeModel, StructuredParams};
use super::ids::deterministic_id;
use super::import_audio::require_allowed_licence;
use super::project_create::{TIME_SIGNATURE_PARAM, parse_time_signature};
use crate::locale::{Locale, Msg};

/// `create: true` 且没给 `clipName` 时的片段名（**不是**身份，只是给人看的标签）。
pub const DEFAULT_NEW_CLIP_NAME: &str = "Clip";

/// 可编辑显示名（轨名 / 片段名 / 段落名 / 场景名 / 设备名 / 预制名）的统一上限：Unicode 码点计数，
/// 与顶层 `clipName` / `trackName` 实参的 `maxLength` 对齐。
pub const MAX_DISPLAY_NAME_CHARS: usize = 200;

/// 音频片段被要求量化时的替代对齐手段（T-FIX-2020339）：音频摆放没有音符
/// 集合可量化，对齐网格靠平移摆放起点到吸附 tick。
const AUDIO_CLIP_ALIGN_HINT: &str = "音频片段没有音符集合可量化；要对齐网格，用 yeban_edit_notes 的 \
    placement:{kind:\"move\",placementId,startTick:snapped} 平移该音频摆放，\
    snapped = round(startTick/gridTicks)*gridTicks（startTick 为摆放当前起点）";

/// 音符级操作落在非 MIDI 片段上的替代手段（T-FIX-2020339）。
const NOTE_OP_NEEDS_MIDI_HINT: &str = "音符操作只能作用于 MIDI 片段；音频片段请改用音频操作 \
    （setClipGain / setClipAudioExtras）或 placement 平移/裁剪摆放";

/// 音高变换（scaleSnap/modeTransform）落在非 MIDI 片段上的替代手段。
const PITCH_TRANSFORM_NEEDS_MIDI_HINT: &str = "音高变换只能作用于 MIDI 片段的音符；\
    音频片段改音高请用 setClipAudioExtras 的 pitchShiftCents";

/// 音频专属操作落在非音频片段上的说明（T-FIX-2020339）。
const AUDIO_ONLY_OP_HINT: &str =
    "setClipGain / setClipAudioExtras 只作用于音频片段；MIDI 片段没有 gain_db 或混音附加参数可改";

/// `yeban_edit_notes` 乐观并发护栏参数名（`yeban_query_project` 的 `snapshotRevision` 可作别名传入）。
pub const EXPECTED_REVISION_PARAM: &str = "expectedRevision";

/// 材料创建形态的开关实参名（`arguments.create`，缺省 `false` = 旧行为）。
pub const CREATE_PARAM: &str = "create";

/// 材料创建形态的片段名实参（`arguments.clipName`，可选）。
pub const CLIP_NAME_PARAM: &str = "clipName";

/// `add` 音符对象里的**概率触发**字段名（`ops[].note.probability`，可选）。
pub const PROBABILITY_FIELD: &str = "probability";

/// `add` 音符对象里的**连击**字段名（`ops[].note.ratchet`，可选）。
pub const RATCHET_FIELD: &str = "ratchet";

/// `add` 音符对象里的**微时序**字段名（`ops[].note.microTimingTicks`，可选，单位：tick）。
pub const MICRO_TIMING_FIELD: &str = "microTimingTicks";

/// `add` 音符对象里的**弯音曲线**字段名（`ops[].note.pitchBendCurve`，可选）。
pub const PITCH_BEND_CURVE_FIELD: &str = "pitchBendCurve";

/// `add` 音符对象里的**滑音**字段名（`ops[].note.slide`，可选）。
pub const SLIDE_FIELD: &str = "slide";

/// `slide` 对象里的**时值**字段名（可选字段 `slide` 的必填子字段，单位 tick）。
pub const SLIDE_DURATION_FIELD: &str = "durationTicks";

/// `slide` 对象里的**目标音高**字段名（必填，MIDI `0..=127`）。
pub const SLIDE_TARGET_PITCH_FIELD: &str = "targetPitch";

/// `slide` 对象里的**曲线形状**字段名（可选，缺省 `Linear`）。
pub const SLIDE_CURVE_FIELD: &str = "curve";

/// `slide` 对象**允许**出现的全部键。
pub const SLIDE_FIELDS: [&str; 3] = [
    SLIDE_DURATION_FIELD,
    SLIDE_TARGET_PITCH_FIELD,
    SLIDE_CURVE_FIELD,
];

/// `add` 音符对象里的 **MIDI 通道**字段名（`ops[].note.channel`，可选，`0..=15`）。
pub const CHANNEL_FIELD: &str = "channel";

/// `add` 音符对象里的**歌词音节**字段名（`ops[].note.syllable`，可选，字符串）。
pub const SYLLABLE_FIELD: &str = "syllable";

/// `add` 音符对象里的**音素序列**字段名（`ops[].note.phonemes`，可选，字符串数组）。
pub const PHONEMES_FIELD: &str = "phonemes";

/// `add` 音符对象里的**逐音微分音偏移**字段名（`ops[].note.detuneCents`，可选，音分 `-1200..=1200`）。
pub const DETUNE_CENTS_FIELD: &str = "detuneCents";

/// `add.note` 对象**允许**出现的全部键。
pub const NOTE_FIELDS: &[&str] = &[
    "id",
    "startTick",
    "pitch",
    "articulation",
    "durationTicks",
    "velocity",
    CHANNEL_FIELD,
    PROBABILITY_FIELD,
    RATCHET_FIELD,
    MICRO_TIMING_FIELD,
    PITCH_BEND_CURVE_FIELD,
    SLIDE_FIELD,
    SYLLABLE_FIELD,
    PHONEMES_FIELD,
    DETUNE_CENTS_FIELD,
];

/// `ops[].kind` 的**音符时间位置**形态名（写 [`Op::SetNoteTiming`]）。
pub const SET_NOTE_TIMING_KIND: &str = "setNoteTiming";

/// 音符时间位置形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
pub const SET_NOTE_TIMING_NOTE_FIELD: &str = "noteId";

/// 音符时间位置形态的**起点**字段名（`ops[].startTick`，必填，`u64` tick）。
pub const SET_NOTE_TIMING_START_FIELD: &str = "startTick";

/// 音符时间位置形态的**时值**字段名（`ops[].durationTicks`，必填，正整数 tick）。
pub const SET_NOTE_TIMING_DURATION_FIELD: &str = "durationTicks";

/// 音符时间位置形态允许出现的**全部**键（判别键 + 三个必填字段）。
pub const SET_NOTE_TIMING_FIELDS: [&str; 4] = [
    "kind",
    SET_NOTE_TIMING_NOTE_FIELD,
    SET_NOTE_TIMING_START_FIELD,
    SET_NOTE_TIMING_DURATION_FIELD,
];

/// `ops[].kind` 的**音符表现力**形态名（写 [`Op::SetNoteExpression`]）。
pub const SET_NOTE_EXPRESSION_KIND: &str = "setNoteExpression";

/// 音符表现力形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
pub const SET_NOTE_EXPRESSION_NOTE_FIELD: &str = SET_NOTE_TIMING_NOTE_FIELD;

/// 音符表现力形态的**概率**字段名（`ops[].probability`，必填，`0.0..=1.0` 的数字或 `null`）。
pub const SET_NOTE_EXPRESSION_PROBABILITY_FIELD: &str = PROBABILITY_FIELD;

/// 音符表现力形态的**连击**字段名（`ops[].ratchet`，必填，`1..=16` 的整数或 `null`）。
pub const SET_NOTE_EXPRESSION_RATCHET_FIELD: &str = RATCHET_FIELD;

/// 音符表现力形态的**微时序**字段名（`ops[].microTimingTicks`，必填，
pub const SET_NOTE_EXPRESSION_MICRO_TIMING_FIELD: &str = MICRO_TIMING_FIELD;

/// 音符表现力形态允许出现的**全部**键（判别键 + 一个身份 + 三个必填值）。
pub const SET_NOTE_EXPRESSION_FIELDS: [&str; 5] = [
    "kind",
    SET_NOTE_EXPRESSION_NOTE_FIELD,
    SET_NOTE_EXPRESSION_PROBABILITY_FIELD,
    SET_NOTE_EXPRESSION_RATCHET_FIELD,
    SET_NOTE_EXPRESSION_MICRO_TIMING_FIELD,
];

/// `ops[].kind` 的**音符音高形状**形态名（写 [`Op::SetNotePitchShape`]）。
pub const SET_NOTE_PITCH_SHAPE_KIND: &str = "setNotePitchShape";

/// 音符音高形状形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
pub const SET_NOTE_PITCH_SHAPE_NOTE_FIELD: &str = SET_NOTE_EXPRESSION_NOTE_FIELD;

/// 音符音高形状形态的**新弯音曲线**字段名（必填，`[[tick, cents], ...]`）。
pub const SET_NOTE_PITCH_SHAPE_NEW_BEND_FIELD: &str = "newPitchBendCurve";

/// 音符音高形状形态的**新滑音**字段名（必填，对象或 `null` = 清空）。
pub const SET_NOTE_PITCH_SHAPE_NEW_SLIDE_FIELD: &str = "newSlide";

/// 音符音高形状形态允许出现的**全部**键（判别键 + 一个身份 + 两个必填新值）。
pub const SET_NOTE_PITCH_SHAPE_FIELDS: [&str; 4] = [
    "kind",
    SET_NOTE_PITCH_SHAPE_NOTE_FIELD,
    SET_NOTE_PITCH_SHAPE_NEW_BEND_FIELD,
    SET_NOTE_PITCH_SHAPE_NEW_SLIDE_FIELD,
];

/// `ops[].kind` 的**逐点弯音**形态名（写 [`Op::SetNotePitchBendPoint`]，ADR-0019）。
pub const SET_PITCH_BEND_POINT_KIND: &str = "setPitchBendPoint";

/// 逐点弯音形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
pub const SET_PITCH_BEND_POINT_NOTE_FIELD: &str = SET_NOTE_PITCH_SHAPE_NOTE_FIELD;

/// 逐点弯音形态的**点坐标**字段名（音符局部 tick，必填，非负整数；ADR-0012 D1）。
pub const SET_PITCH_BEND_POINT_TICK_FIELD: &str = "tick";

/// 逐点弯音形态的**音分**字段名（必填、可为 `null` = 删除该点）。
pub const SET_PITCH_BEND_POINT_CENTS_FIELD: &str = "cents";

/// 逐点弯音形态允许出现的**全部**键（判别键 + 一个身份 + 坐标 + 音分）。
pub const SET_PITCH_BEND_POINT_FIELDS: [&str; 4] = [
    "kind",
    SET_PITCH_BEND_POINT_NOTE_FIELD,
    SET_PITCH_BEND_POINT_TICK_FIELD,
    SET_PITCH_BEND_POINT_CENTS_FIELD,
];

/// `ops[].kind` 的**逐音微分音**形态名（写 [`Op::SetNoteDetune`]）。
pub const SET_NOTE_DETUNE_KIND: &str = "setNoteDetune";

/// 逐音微分音形态的**目标音符**字段名（`ops[].noteId`，必填，ULID）。
pub const SET_NOTE_DETUNE_NOTE_FIELD: &str = SET_PITCH_BEND_POINT_NOTE_FIELD;

/// 逐音微分音形态的**音分偏移**字段名（必填、可为 `null` = 清空 / 0 音分）。
pub const SET_NOTE_DETUNE_CENTS_FIELD: &str = DETUNE_CENTS_FIELD;

/// 逐音微分音形态允许出现的**全部**键（判别键 + 音符身份 + 音分偏移）。
pub const SET_NOTE_DETUNE_FIELDS: [&str; 3] = [
    "kind",
    SET_NOTE_DETUNE_NOTE_FIELD,
    SET_NOTE_DETUNE_CENTS_FIELD,
];

/// `yeban_edit_notes` 的**摆放**实参名（`arguments.placement`，可选）。
pub const PLACEMENT_FIELD: &str = "placement";

/// 音频摆放的**素材内起点**（帧, 0 起; 与模型 `ClipPlacement::source_start_samples` 同名同单位）。
pub const SOURCE_START_SAMPLES_FIELD: &str = "sourceStartSamples";

/// `placement` 对象里 `add` 形态**允许**出现的全部键。
pub const PLACEMENT_FIELDS: &[&str] = &[
    "startTick",
    "durationTicks",
    "placementId",
    "muted",
    LOOP_ENABLED_FIELD,
    LOOP_START_TICK_FIELD,
    LOOP_END_TICK_FIELD,
    FADE_IN_TICKS_FIELD,
    FADE_OUT_TICKS_FIELD,
    SOURCE_START_SAMPLES_FIELD,
];

/// ⭐ `#241`：`add` 摆放的循环开关（`placement.loopEnabled`，可选；缺省 `false`）。
pub const LOOP_ENABLED_FIELD: &str = "loopEnabled";

/// ⭐ `#241`：循环区间起点（`placement.loopStartTick`，可选；缺省 0，摆放相对 tick）。
pub const LOOP_START_TICK_FIELD: &str = "loopStartTick";

/// ⭐ `#241`：循环区间终点（`placement.loopEndTick`，可选；启用时缺省 = 片段内容长度，
pub const LOOP_END_TICK_FIELD: &str = "loopEndTick";

/// ⭐ T-FIX-374：淡入时长（`placement.fadeInTicks`，可选；tick，必须 > 0）。
pub const FADE_IN_TICKS_FIELD: &str = "fadeInTicks";

/// ⭐ T-FIX-374：淡出时长（`placement.fadeOutTicks`，可选；tick，必须 > 0）。
pub const FADE_OUT_TICKS_FIELD: &str = "fadeOutTicks";

/// `placement.kind` 的字段名（形态判别键，可选；缺省 = [`PLACEMENT_KIND_ADD`]）。
pub const PLACEMENT_KIND_FIELD: &str = "kind";

/// `placement.kind` 的**新增**形态：把**已在池子里**的片段摆到时间轴上
pub const PLACEMENT_KIND_ADD: &str = "add";

/// `placement.kind` 的**平移**形态：改动一条**已经存在**的摆放的起点。
pub const PLACEMENT_KIND_MOVE: &str = "move";

/// `placement.kind` 的**交换**形态：一次交换两条已有摆放的位置（起点 + 所在轨）。
pub const PLACEMENT_KIND_SWAP: &str = "swap";

/// `placement.kind` 的**取走**形态：把一条**已经存在**的摆放从时间轴上移除。
pub const PLACEMENT_KIND_REMOVE: &str = "remove";

/// `placement.kind` 的**素材内起点**形态：改一条**已有**音频摆放从素材第几帧开始读
pub const PLACEMENT_KIND_SOURCE_START: &str = "sourceStart";

/// `placement.kind` 的**改时长**形态（T-FIX-1424）：带 `placementId` 与 `durationTicks`，
pub const PLACEMENT_KIND_RESIZE: &str = "resize";

/// `placement.kind` 的合法取值集合（错误信息与判据共用同一份真相）。
pub const PLACEMENT_KINDS: [&str; 6] = [
    PLACEMENT_KIND_ADD,
    PLACEMENT_KIND_MOVE,
    PLACEMENT_KIND_SWAP,
    PLACEMENT_KIND_REMOVE,
    PLACEMENT_KIND_SOURCE_START,
    PLACEMENT_KIND_RESIZE,
];

/// `sourceStart` 形态允许出现的全部键（判别键 + 摆放身份 + 素材内起点）。
pub const PLACEMENT_SOURCE_START_FIELDS: [&str; 3] = [
    PLACEMENT_KIND_FIELD,
    "placementId",
    SOURCE_START_SAMPLES_FIELD,
];

/// `placement.add` 自带的目标音轨键（T-FIX-709）。
pub const PLACEMENT_TARGET_TRACK_FIELD: &str = "trackId";

/// `add` 形态允许的键 = [`PLACEMENT_FIELDS`] **加上**判别键。
pub const PLACEMENT_ADD_FIELDS: &[&str] = &[
    PLACEMENT_KIND_FIELD,
    PLACEMENT_TARGET_TRACK_FIELD,
    "startTick",
    "durationTicks",
    "placementId",
    "muted",
    LOOP_ENABLED_FIELD,
    LOOP_START_TICK_FIELD,
    LOOP_END_TICK_FIELD,
    FADE_IN_TICKS_FIELD,
    FADE_OUT_TICKS_FIELD,
    SOURCE_START_SAMPLES_FIELD,
];

/// `move` 形态允许的键：判别键 + 单条身份/目标起点，或批量身份列表 + 相对位移；
/// `trackId` 是跨轨移动的目标轨（单条与批量均可，省略 = 留在原轨）。
pub const PLACEMENT_MOVE_FIELDS: &[&str] = &[
    PLACEMENT_KIND_FIELD,
    "startTick",
    "placementId",
    PLACEMENT_IDS_FIELD,
    PLACEMENT_DELTA_TICK_FIELD,
    PLACEMENT_TARGET_TRACK_FIELD,
];

/// 批量 placement move 的身份列表（与 `placementId` 互斥）。
pub const PLACEMENT_IDS_FIELD: &str = "placementIds";

/// 多选批量 id 列表（`trackIds`/`placementIds`）上限
/// （ISS-MY9ZCNQX-A87716）：无上限时数万条 id 的展开/校验/错误合并
/// 是二次复杂度，单次调用可楔死 MCP 会话数分钟且无取消面。超限
/// 响亮拒绝并提示分批；schema `maxItems` 与此同值。
pub const MAX_BATCH_IDS: usize = 1024;

/// 批量 placement move 的相对位移（tick，可为负；所有 `placementIds` 共用）。
pub const PLACEMENT_DELTA_TICK_FIELD: &str = "deltaTick";

/// 批量 `move` 形态允许的键：判别键 + 身份列表 + 相对位移 + 可选目标轨。
pub const PLACEMENT_BATCH_MOVE_FIELDS: &[&str] = &[
    PLACEMENT_KIND_FIELD,
    PLACEMENT_IDS_FIELD,
    PLACEMENT_DELTA_TICK_FIELD,
    PLACEMENT_TARGET_TRACK_FIELD,
];

/// 单条 `move` 的 delta 形态（`placementId` + `deltaTick`，手势拖动常用）。
pub const PLACEMENT_SINGLE_DELTA_MOVE_FIELDS: &[&str] = &[
    PLACEMENT_KIND_FIELD,
    "placementId",
    PLACEMENT_DELTA_TICK_FIELD,
    PLACEMENT_TARGET_TRACK_FIELD,
];

/// `swap` 形态允许的键：判别键 + 两条要互换位置的摆放身份。
pub const PLACEMENT_SWAP_FIELDS: &[&str] =
    &[PLACEMENT_KIND_FIELD, "placementId", "otherPlacementId"];

/// `remove` 形态允许的键：判别键 + 单条身份，或批量身份列表（与 `placementId` 互斥）。
pub const PLACEMENT_REMOVE_FIELDS: &[&str] =
    &[PLACEMENT_KIND_FIELD, "placementId", PLACEMENT_IDS_FIELD];

/// `resize` 形态允许的键（T-FIX-1424）：判别键 + 摆放身份 + 新时长。
pub const PLACEMENT_RESIZE_FIELDS: &[&str] =
    &[PLACEMENT_KIND_FIELD, "placementId", "durationTicks"];

/// `ops[].kind` 的**静态混音值**形态名（写 [`Op::SetParam`]）。
pub const SET_PARAM_KIND: &str = "setParam";

/// `setParam` 的**目标**字段名（`ops[].lane`，必填）。
pub const SET_PARAM_LANE_FIELD: &str = "lane";

/// `setParam` 的**新值**字段名（`ops[].value`，数字；与 `delta` 二选一）。
pub const SET_PARAM_VALUE_FIELD: &str = "value";

/// `setParam` 的**相对增量**字段名（`ops[].delta`，数字；与 `value` 二选一，
/// 服务端基于每个实例的当前值加增量，保持各实例偏移，T-FIX-2020347）。
pub const SET_PARAM_DELTA_FIELD: &str = "delta";

/// `setParam` 写**设备参数**时的**槽位下标**字段名（`ops[].slotIndex`；
/// 与 `deviceId` 二选一或同给须一致，T-FIX-2020348）。
pub const SET_PARAM_SLOT_FIELD: &str = "slotIndex";

/// `setParam` 写**设备参数**时的**参数下标**字段名（`ops[].paramIndex`，`lane == "DeviceParam"` 时必填）。
pub const SET_PARAM_PARAM_FIELD: &str = "paramIndex";

/// `setParam` 写**设备参数**时的**按名寻址**字段名（`ops[].paramName`，可选）。
pub const SET_PARAM_PARAM_NAME_FIELD: &str = "paramName";

/// `setParam` 的**可选逐条目标音轨**字段名（`ops[].trackId`，缺省 = 顶层 `trackId`）。
pub const SET_PARAM_TRACK_FIELD: &str = "trackId";

/// `setParam` 操作对象允许出现的**全部**键（判别键 + 目标 + 新值 + 设备寻址）。
pub const SET_PARAM_FIELDS: [&str; 9] = [
    "kind",
    SET_PARAM_LANE_FIELD,
    SET_PARAM_VALUE_FIELD,
    SET_PARAM_DELTA_FIELD,
    SET_PARAM_TRACK_FIELD,
    SET_PARAM_SLOT_FIELD,
    DEVICE_ID_FIELD,
    SET_PARAM_PARAM_FIELD,
    SET_PARAM_PARAM_NAME_FIELD,
];

/// `ops[].kind` 的**音轨静音**形态名（写 [`Op::SetTrackMute`]）。
pub const SET_TRACK_MUTE_KIND: &str = "setTrackMute";

/// `ops[].kind` 的**音轨独奏**形态名（写 [`Op::SetTrackSolo`]）。
pub const SET_TRACK_SOLO_KIND: &str = "setTrackSolo";

/// `ops[].kind` 的**音轨极性反转**形态名（写 [`Op::SetTrackPolarity`]）。
pub const SET_TRACK_POLARITY_KIND: &str = "setTrackPolarity";

/// `ops[].kind` 的**音轨延时**形态名（写 [`Op::SetTrackDelay`]）。
pub const SET_TRACK_DELAY_KIND: &str = "setTrackDelay";

/// `setTrackDelay` 的**采样数**字段名（`ops[].delaySamples`，可选，整数采样）。
pub const SET_TRACK_DELAY_SAMPLES_FIELD: &str = "delaySamples";

/// `setTrackDelay` 的**毫秒数**字段名（`ops[].delayMs`，可选，有限毫秒数）。
pub const SET_TRACK_DELAY_MS_FIELD: &str = "delayMs";

/// `setTrackDelay` 允许出现的**全部**键（判别键 + 可选的目标音轨 + 两个单位字段）。
pub const SET_TRACK_DELAY_FIELDS: [&str; 4] = [
    "kind",
    TRACK_FLAG_TRACK_FIELD,
    SET_TRACK_DELAY_SAMPLES_FIELD,
    SET_TRACK_DELAY_MS_FIELD,
];

/// `ops[].kind` 的**轨调律偏移**形态名（写 [`Op::SetTrackTune`]）。
pub const SET_TRACK_TUNE_KIND: &str = "setTrackTune";

/// `setTrackTune` 的**音分**字段名（`ops[].tuneCents`，必填，有限音分）。
pub const SET_TRACK_TUNE_CENTS_FIELD: &str = "tuneCents";

/// `setTrackTune` 允许出现的**全部**键（判别键 + 可选的目标音轨 + 音分字段）。
pub const SET_TRACK_TUNE_FIELDS: [&str; 3] =
    ["kind", TRACK_FLAG_TRACK_FIELD, SET_TRACK_TUNE_CENTS_FIELD];

/// `ops[].kind` 的**走带配置**形态名（写 [`Op::SetTransportConfig`]）。
pub const SET_TRANSPORT_CONFIG_KIND: &str = "setTransportConfig";

/// `setTransportConfig` 的**节拍器开关**字段名（`ops[].metronomeEnabled`，必填，布尔）。
pub const TRANSPORT_METRONOME_FIELD: &str = "metronomeEnabled";

/// `setTransportConfig` 的**预备小节数**字段名（`ops[].countInBars`，必填，整数 `0..=MAX_COUNT_IN_BARS`）。
pub const TRANSPORT_COUNT_IN_FIELD: &str = "countInBars";

/// `setTransportConfig` 的**启动量化**字段名（`ops[].launchQuantization`，必填，枚举串）。
pub const TRANSPORT_LAUNCH_FIELD: &str = "launchQuantization";

/// `setTransportConfig` 的**节拍器音量**字段名（可选，0..=100 百分比；省略 = 保持工程现值）。
pub const TRANSPORT_METRONOME_VOLUME_FIELD: &str = "metronomeVolume";

/// 走带配置形态允许出现的**全部**键（判别键 `kind` ＋ 三个必填字段 + 可选音量）。
pub const TRANSPORT_CONFIG_FIELDS: [&str; 5] = [
    "kind",
    TRANSPORT_METRONOME_FIELD,
    TRANSPORT_COUNT_IN_FIELD,
    TRANSPORT_LAUNCH_FIELD,
    TRANSPORT_METRONOME_VOLUME_FIELD,
];

/// 音轨开关形态的**规范新值**字段名（`ops[].value`，与读回键二选一，布尔）。
pub const TRACK_FLAG_VALUE_FIELD: &str = "value";

/// `setTrackMute` 的读回键别名（`ops[].mute`）：与 `yeban_query_project` 回读的
pub const TRACK_FLAG_MUTE_ALIAS_FIELD: &str = "mute";

/// `setTrackSolo` 的读回键别名（`ops[].solo`）。
pub const TRACK_FLAG_SOLO_ALIAS_FIELD: &str = "solo";

/// `setTrackPolarity` 的读回键别名（`ops[].invert_polarity`，模型字段同词）。
pub const TRACK_FLAG_POLARITY_ALIAS_FIELD: &str = "invert_polarity";

/// 音轨开关形态的**可选逐条目标音轨**字段名（`ops[].trackId`，缺省 = 顶层 `trackId`）。
pub const TRACK_FLAG_TRACK_FIELD: &str = "trackId";

/// 音轨开关形态允许出现的**基础**键（判别键 + 规范新值键 + 可选的目标音轨键）。
pub const TRACK_FLAG_FIELDS: [&str; 3] = ["kind", TRACK_FLAG_VALUE_FIELD, TRACK_FLAG_TRACK_FIELD];

/// `ops[].kind` 的**多轨区间删除关缝**形态名（ripple delete，T-FIX-2020343）。
pub const DELETE_RANGE_KIND: &str = "deleteRange";

/// `deleteRange` 允许出现的全部键。
pub const DELETE_RANGE_FIELDS: [&str; 4] = ["kind", "startTick", "endTick", "trackIds"];

/// `ops[].kind` 的**全集**（规范顺序：四个音符 / 池级 / 音轨级 / 设备级 / 摆放形态在前，
pub const OP_KINDS: &[&str] = &[
    "add",
    ADD_CHORD_KIND,
    ADD_NOTES_KIND,
    "delete",
    "move",
    "velocity",
    SET_NOTE_TIMING_KIND,
    SET_NOTE_EXPRESSION_KIND,
    SET_NOTE_PITCH_SHAPE_KIND,
    SET_PITCH_BEND_POINT_KIND,
    TRANSPOSE_CLIP_KIND,
    SHIFT_CLIP_KIND,
    QUANTIZE_CLIP_KIND,
    INVERT_CLIP_KIND,
    RETROGRADE_CLIP_KIND,
    HUMANIZE_CLIP_KIND,
    VELOCITY_SHAPE_CLIP_KIND,
    CHORD_STAGGER_CLIP_KIND,
    DUPLICATE_CLIP_KIND,
    REMOVE_CLIP_KIND,
    REMOVE_ASSET_KIND,
    SET_ASSET_KIND,
    REMOVE_TRACK_KIND,
    INSERT_DEVICE_KIND,
    REMOVE_DEVICE_KIND,
    MOVE_DEVICE_KIND,
    SET_PARAM_KIND,
    SET_TRACK_MUTE_KIND,
    SET_TRACK_SOLO_KIND,
    SET_TRACK_POLARITY_KIND,
    SET_TRACK_DELAY_KIND,
    SET_TRACK_TUNE_KIND,
    SET_TRANSPORT_CONFIG_KIND,
    SET_TEMPO_KIND,
    SET_AUTHOR_KIND,
    SET_TITLE_KIND,
    SET_LYRICS_KIND,
    SET_TIME_SIGNATURE_KIND,
    SET_KEY_SIGNATURE_KIND,
    SET_TEMPO_POINT_KIND,
    SET_TIME_SIGNATURE_POINT_KIND,
    SET_TRACK_NAME_KIND,
    SET_CLIP_NAME_KIND,
    SET_CLIP_GAIN_KIND,
    SET_CLIP_AUDIO_EXTRAS_KIND,
    SET_DEVICE_NAME_KIND,
    SET_DEVICE_BYPASSED_KIND,
    SET_CLIP_PLACEMENT_MUTED_KIND,
    SET_CLIP_PLACEMENT_SOLO_KIND,
    SET_CLIP_PLACEMENT_LOOP_KIND,
    SET_TRACK_COLOR_KIND,
    SET_TRACK_SAMPLER_KIND,
    SET_CLIP_PLACEMENT_DURATION_KIND,
    SET_CLIP_PLACEMENT_OFFSET_KIND,
    SET_CLIP_PLACEMENT_FADE_KIND,
    SET_CLIP_PLACEMENT_CUE_KIND,
    SET_AUTOMATION_LANE_KIND,
    REMOVE_AUTOMATION_POINT_KIND,
    SET_ROUTING_GAIN_KIND,
    DISCONNECT_ROUTING_KIND,
    CONNECT_ROUTING_KIND,
    REMOVE_ROUTING_NODE_KIND,
    ADD_ROUTING_NODE_KIND,
    ADD_TRACK_KIND,
    DUPLICATE_TRACK_KIND,
    REMOVE_SECTION_KIND,
    SET_SECTION_KIND,
    INSERT_TIME_KIND,
    REMOVE_SCENE_KIND,
    SET_SCENE_KIND,
    DELETE_RANGE_KIND,
];

/// 错误载荷里 `supportedKinds` 的示例条数上限（完整清单走 tools/list 的
/// `yeban_edit_notes.ops.items`，不再在每次 unknown-kind 错误里倾倒 66 个 kind）。
pub const UNKNOWN_KIND_SUPPORTED_SAMPLE: usize = 8;

/// 传输/播放控制类 kind（stdio 形态没有对应的 op，错误里必须明说不可用）。
pub const TRANSPORT_LIKE_KINDS: &[&str] = &[
    "play",
    "pause",
    "stop",
    "seek",
    "playhead",
    "setPlayhead",
    "setPlayheadTicks",
    "setTransportPlayhead",
    "jumpToPlayhead",
    "setPosition",
    "setTransportPosition",
    "playPause",
    "startPlayback",
    "stopPlayback",
    "transportPlay",
    "transportStop",
];

/// 大小写不敏感的 transport-like kind 判定（唯一发布面）。
#[must_use]
pub fn is_transport_like_kind(kind: &str) -> bool {
    TRANSPORT_LIKE_KINDS
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(kind))
}

fn unknown_kind_fault(kind: &str) -> Fault {
    let transport = is_transport_like_kind(kind);
    let preview = &OP_KINDS[..OP_KINDS.len().min(UNKNOWN_KIND_SUPPORTED_SAMPLE)];
    let (message, hint) = if transport {
        (
            format!(
                "unknown `kind`: `{}`；stdio 形态不提供 play/seek/playhead 等 transport 播放/定位 op（不能播放或移动播放头）",
                bounded_echo(kind)
            ),
            "stdio 形态没有 play/seek/playhead 等 transport 控制 op；不要重试该 op。yeban_edit_notes 只编辑工程内容（setTransportConfig 仅配置节拍器/预备拍/量化）；完整 kind 清单见 tools/list 的 yeban_edit_notes.ops.items",
        )
    } else {
        (
            format!(
                "unknown `kind`: `{}`（supportedKinds 仅列前 {UNKNOWN_KIND_SUPPORTED_SAMPLE} 个示例，完整清单见 tools/list）",
                bounded_echo(kind)
            ),
            "error.data.supportedKinds 仅列出示例；完整 kind 清单见 tools/list 的 yeban_edit_notes.ops.items",
        )
    };
    Fault::invalid_param(
        message,
        serde_json::json!({
            "received": bounded_echo(kind),
            "transportControlUnavailable": transport,
            "supportedKinds": preview,
            "supportedKindsTotal": OP_KINDS.len(),
            "supportedKindsTruncated": OP_KINDS.len() > preview.len(),
            "hint": hint,
        }),
    )
}

/// **读**工具顶层 `clipId` 的 kind 清单（`#177` 坑④：`clipId` 从无条件必填改成条件必需）。
pub const ENVELOPE_CLIP_KINDS: &[&str] = &[
    "add",
    ADD_CHORD_KIND,
    ADD_NOTES_KIND,
    "delete",
    "move",
    "velocity",
    SET_NOTE_TIMING_KIND,
    SET_NOTE_EXPRESSION_KIND,
    SET_NOTE_PITCH_SHAPE_KIND,
    SET_PITCH_BEND_POINT_KIND,
    TRANSPOSE_CLIP_KIND,
    SHIFT_CLIP_KIND,
    QUANTIZE_CLIP_KIND,
    INVERT_CLIP_KIND,
    RETROGRADE_CLIP_KIND,
    HUMANIZE_CLIP_KIND,
    VELOCITY_SHAPE_CLIP_KIND,
    CHORD_STAGGER_CLIP_KIND,
    DUPLICATE_CLIP_KIND,
    REMOVE_CLIP_KIND,
];

/// **读/写音符**的 kind 清单 —— [`NoteOp::is_note_level`] 的**唯一发布面**。
pub const NOTE_LEVEL_KINDS: &[&str] = &[
    "add",
    ADD_CHORD_KIND,
    ADD_NOTES_KIND,
    "delete",
    "move",
    "velocity",
    SET_NOTE_TIMING_KIND,
    SET_NOTE_EXPRESSION_KIND,
    SET_NOTE_PITCH_SHAPE_KIND,
    SET_PITCH_BEND_POINT_KIND,
    TRANSPOSE_CLIP_KIND,
    SHIFT_CLIP_KIND,
    QUANTIZE_CLIP_KIND,
    INVERT_CLIP_KIND,
    RETROGRADE_CLIP_KIND,
    HUMANIZE_CLIP_KIND,
    VELOCITY_SHAPE_CLIP_KIND,
    CHORD_STAGGER_CLIP_KIND,
];

/// `setParam` 能写的**静态目标**（[`Op::SetParam`] 里"有静态值可写"的那三个）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StaticLane {
    /// 音轨静态音量（`TrackV3::volume_db`，单位 dB，有限值）。
    TrackVolume,
    /// 音轨静态声相（`TrackV3::pan`，-1.0..=1.0）。
    TrackPan,
    /// 设备静态参数（`track.devices[slotIndex].params[paramIndex].value`）。
    DeviceParam {
        /// `track.devices` 里的槽位下标；`None` = 只给了 `deviceId`
        /// 稳定身份寻址（T-FIX-2020348），编译期解析成下标。
        slot_index: Option<usize>,
        /// 设备稳定身份（`ops[].deviceId`）；与 `slot_index` 二选一或
        /// 同给须指向同一台设备，编译后回填命中的身份供回显。
        device_id: Option<EntityId>,
        /// 该设备 `params` 里的参数下标；`None` = 调用方只给了 `paramName`，
        param_index: Option<usize>,
        /// 调用方给的参数名（`paramName`）；编译期被消费（解析/一致性核对）
        param_name: Option<String>,
    },
}

impl StaticLane {
    /// 允许的目标名，**规范顺序**（错误信息的 `allowed` 与判据共用）。
    pub const NAMES: [&'static str; 3] = [
        LaneKind::TrackVolume.as_str(),
        LaneKind::TrackPan.as_str(),
        LaneKind::DeviceParam.as_str(),
    ];

    /// 把目标落到具体音轨上（[`Op::SetParam`] 的载荷）。
    #[must_use]
    pub fn target(self, track_id: EntityId) -> AutomationTarget {
        match self {
            Self::TrackVolume => AutomationTarget::TrackVolume { track_id },
            Self::TrackPan => AutomationTarget::TrackPan { track_id },
            Self::DeviceParam {
                slot_index,
                param_index,
                ..
            } => AutomationTarget::DeviceParam {
                track_id,
                slot_index: slot_index
                    .expect("DeviceParam 的 deviceId 必须先经 compile 解析成槽位下标"),
                param_index: param_index
                    .expect("DeviceParam 的 paramName 必须先经 compile 解析成下标"),
            },
        }
    }
}

/// 通道条上的一个**布尔开关**（[`Op::SetTrackMute`] / [`Op::SetTrackSolo`] /
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackFlag {
    /// 音轨静音（`TrackV3::mute`，[`Op::SetTrackMute`]）。
    Mute,
    /// 音轨独奏（`TrackV3::solo`，[`Op::SetTrackSolo`]）。
    Solo,
    /// 音轨极性反转（`TrackV3::invert_polarity`，[`Op::SetTrackPolarity`]）。
    Polarity,
}

impl TrackFlag {
    /// 三个形态名，**规范顺序**（错误信息的 `allowed` 与判据共用）。
    pub const NAMES: [&'static str; 3] = [
        SET_TRACK_MUTE_KIND,
        SET_TRACK_SOLO_KIND,
        SET_TRACK_POLARITY_KIND,
    ];

    /// 该开关在 `arguments.ops[].kind` 里的字面名字（错误信息与判据共用同一份真相）。
    #[must_use]
    pub const fn kind_name(self) -> &'static str {
        match self {
            Self::Mute => SET_TRACK_MUTE_KIND,
            Self::Solo => SET_TRACK_SOLO_KIND,
            Self::Polarity => SET_TRACK_POLARITY_KIND,
        }
    }

    /// 撤销载荷要读的**当前**开关态（`TrackV3::mute` / `TrackV3::solo` /
    #[must_use]
    pub fn read(self, track: &TrackV3) -> bool {
        match self {
            Self::Mute => track.mute,
            Self::Solo => track.solo,
            Self::Polarity => track.invert_polarity.unwrap_or(false),
        }
    }

    /// 该 (开关, 目标态) 打在 Master 主总线上的**机读拒绝 reason**；
    /// `None` = 放行。mute/solo 的 `value: false` 是存量工程（守卫上线前
    /// 已带 Master mute/solo）的解静音/解独奏出路，恒放行；极性反转在
    /// Master 上任何目标态都无渲染消费，恒拒绝（T-FIX-2020278）。
    #[must_use]
    pub const fn master_guard_reason(self, value: bool) -> Option<&'static str> {
        match (self, value) {
            (Self::Mute, true) => Some("masterBusTrackCannotBeMuted"),
            (Self::Solo, true) => Some("masterBusTrackCannotBeSoloed"),
            (Self::Polarity, _) => Some("masterPolarityUnsupported"),
            (Self::Mute | Self::Solo, false) => None,
        }
    }

    /// 编译成模型变体（`old_*` 由调用方从文档读入）。
    #[must_use]
    pub const fn compile(self, track_id: EntityId, old: bool, new: bool) -> Op {
        match self {
            Self::Mute => Op::SetTrackMute {
                track_id,
                old_mute: old,
                new_mute: new,
            },
            Self::Solo => Op::SetTrackSolo {
                track_id,
                old_solo: old,
                new_solo: new,
            },
            Self::Polarity => Op::SetTrackPolarity {
                track_id,
                old_invert: old,
                new_invert: new,
            },
        }
    }
}

/// 批量 move 里单条已校验的摆放移动。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementMove {
    /// 摆放实际所在音轨（原轨）。
    pub track_id: EntityId,
    /// 移动后所在音轨（无 `placement.trackId` 时 = 原轨）。
    pub target_track_id: EntityId,
    /// 摆放身份。
    pub placement_id: EntityId,
    /// 文档里的现值（模型 `MoveClipPlacement` 的 `old_start_tick`）。
    pub previous_start_tick: u64,
    /// 目标起点（已校验在时间轴上限内）。
    pub new_start_tick: u64,
}

impl PlacementMove {
    /// 编译成模型操作：同轨平移走 `MoveClipPlacement`，跨轨走
    /// `MoveClipPlacementToTrack`（撤销由模型层精确还原原轨与起点）。
    #[must_use]
    pub fn op(&self) -> Op {
        if self.target_track_id == self.track_id {
            Op::MoveClipPlacement {
                track_id: self.track_id,
                placement_id: self.placement_id,
                old_start_tick: self.previous_start_tick,
                new_start_tick: self.new_start_tick,
            }
        } else {
            Op::MoveClipPlacementToTrack {
                from_track: self.track_id,
                to_track: self.target_track_id,
                placement_id: self.placement_id,
                old_start_tick: self.previous_start_tick,
                new_start_tick: self.new_start_tick,
            }
        }
    }
}

/// 批量 remove 里单条已校验的摆放取走。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementRemoval {
    /// 摆放实际所在音轨。
    pub track_id: EntityId,
    /// 被取走的摆放身份。
    pub placement_id: EntityId,
    /// 文档里的现值（模型层的撤销载荷，必须逐字段等于文档现值）。
    pub previous_placement: ClipPlacement,
}

/// 一次 `placement` 实参要做的**摆放编辑**（编译结果）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlacementEdit {
    /// 把池子里的材料摆到 `trackId` 上。
    Add(ClipPlacement),
    /// 把 `placement_id` 这条已有摆放的起点从 `previous_start_tick` 挪到
    Move {
        /// 被平移的摆放身份。
        placement_id: EntityId,
        /// 文档里的现值（模型层据此判 `OpStateMismatch`）。
        previous_start_tick: u64,
        /// 目标起点。
        new_start_tick: u64,
        /// 移动后所在音轨（无 `placement.trackId` 时 = 原轨）。
        target_track_id: EntityId,
    },
    /// 批量平移一组已有摆放（`placementIds` + `deltaTick`）：整组预检后原子应用。
    MoveBatch {
        /// 逐条已解析好的移动（全工程唯一 `placementId` + 实际音轨 + 前后起点）。
        moves: Vec<PlacementMove>,
        /// 本次批量共用的相对位移（tick，可为负）。
        delta_tick: i64,
    },
    /// 交换两条已有摆放的位置（起点 + 所在轨）；单次调用内完成，无需临时槽。
    Swap {
        /// 第一条摆放身份（调用方 `clipId` 对应的那条）。
        placement_id: EntityId,
        /// 第二条摆放身份（全工程唯一，允许与第一条同轨或跨轨）。
        other_placement_id: EntityId,
        /// 第二条摆放当前所在轨。
        other_track_id: EntityId,
        /// 第一条摆放文档里的当前起点（模型层据此判 `OpStateMismatch`）。
        previous_start_tick: u64,
        /// 第二条摆放文档里的当前起点（模型层据此判 `OpStateMismatch`）。
        other_previous_start_tick: u64,
    },
    /// 把一组已有摆放从时间轴上取走（单条 `placementId` 或批量
    /// `placementIds`，整批预检后原子应用、一步 undo 整批恢复）。
    Remove {
        /// 逐条已解析好的取走（全工程唯一 `placementId` + 实际音轨 + 现值）。
        removals: Vec<PlacementRemoval>,
    },
    /// 改一条已有**音频**摆放的素材内起点（帧）。摆放身份不变：
    SourceStart {
        /// 被改的摆放身份（保持不变）。
        placement_id: EntityId,
        /// 文档里的现值（撤销载荷）。
        previous_placement: ClipPlacement,
        /// 新的素材内起点（帧）。
        source_start_samples: u64,
    },
    /// 改一条已有摆放的**时长**（T-FIX-1424）：`placementId` / `startTick` 不变，
    Resize {
        /// 被改的摆放身份（保持不变）。
        placement_id: EntityId,
        /// 文档里现有时长（tick，撤销载荷）。
        old_duration_ticks: u64,
        /// 新时长（tick，必须 ≥ 1）。
        new_duration_ticks: u64,
    },
}

impl PlacementEdit {
    /// 该形态在 `placement.kind` 里的字面名字（错误信息与判据共用同一份真相）。
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Add(_) => PLACEMENT_KIND_ADD,
            Self::Move { .. } | Self::MoveBatch { .. } => PLACEMENT_KIND_MOVE,
            Self::Swap { .. } => PLACEMENT_KIND_SWAP,
            Self::Remove { .. } => PLACEMENT_KIND_REMOVE,
            Self::SourceStart { .. } => PLACEMENT_KIND_SOURCE_START,
            Self::Resize { .. } => PLACEMENT_KIND_RESIZE,
        }
    }
}

/// 单个片段的**发声数**上限（同时发声的音符数）。
pub const MAX_POLYPHONY: usize = 32;

/// `ops[].kind` 的**自动化泳道属性**形态名（写 [`Op::SetAutomationLane`] /
pub const SET_AUTOMATION_LANE_KIND: &str = "setAutomationLane";

/// 泳道形态的**载荷对象**字段名（`ops[].lane`，必填）。
pub const SET_AUTOMATION_LANE_FIELD: &str = "lane";

/// 泳道/点操作自带的音轨字段（`ops[].trackId`，可选；省略时用信封 `trackId`）。
pub const LANE_OP_TRACK_FIELD: &str = "trackId";

/// `setAutomationLane` 操作对象允许出现的全部键（判别键 + 载荷对象 + 自带 trackId）。
pub const SET_AUTOMATION_LANE_OP_FIELDS: [&str; 3] =
    ["kind", SET_AUTOMATION_LANE_FIELD, LANE_OP_TRACK_FIELD];

/// 泳道属性的**读开关**字段名（`ops[].lane.readEnabled`，可选布尔）。
pub const LANE_READ_ENABLED_FIELD: &str = "readEnabled";

/// 泳道属性的**写模式**字段名（`ops[].lane.writeMode`，可选字符串）。
pub const LANE_WRITE_MODE_FIELD: &str = "writeMode";

/// 泳道属性的**取值域覆盖**字段名（`ops[].lane.domain`，可选）。
pub const LANE_DOMAIN_FIELD: &str = "domain";

/// 泳道属性的**取走**字段名（`ops[].lane.remove`，可选布尔，缺省 `false`）。
pub const LANE_REMOVE_FIELD: &str = "remove";

/// `ops[].lane` 对象**允许**出现的全部键。
pub const SET_AUTOMATION_LANE_FIELDS: [&str; 11] = [
    SET_AUTOMATION_LANE_FIELD,
    "edgeId",
    "slotIndex",
    "paramIndex",
    "macroIndex",
    "controller",
    "channel",
    LANE_READ_ENABLED_FIELD,
    LANE_WRITE_MODE_FIELD,
    LANE_DOMAIN_FIELD,
    LANE_REMOVE_FIELD,
];

/// 写模式规范名 ↔ 变体的**唯一**对照表（审计385 C-1 单源化）：清单、解析、回写名
/// 都从这里派生，不再各写一份字面量。
const LANE_WRITE_MODE_TABLE: [(&str, AutomationWriteMode); 4] = [
    ("Off", AutomationWriteMode::Off),
    ("Write", AutomationWriteMode::Write),
    ("Touch", AutomationWriteMode::Touch),
    ("Latch", AutomationWriteMode::Latch),
];

/// `AutomationWriteMode` 的规范变体名（错误信息的 `allowed` 与判据共用），由对照表派生。
pub const LANE_WRITE_MODES: [&str; 4] = {
    let mut names = [""; 4];
    let mut index = 0;
    while index < LANE_WRITE_MODE_TABLE.len() {
        names[index] = LANE_WRITE_MODE_TABLE[index].0;
        index += 1;
    }
    names
};

/// 规范名 → 写模式；未知/别名写法返回 `None`。
#[must_use]
pub(crate) fn parse_lane_write_mode(text: &str) -> Option<AutomationWriteMode> {
    LANE_WRITE_MODE_TABLE
        .iter()
        .find(|(name, _)| *name == text)
        .map(|(_, mode)| *mode)
}

/// 写模式 → 规范名（对照表覆盖全部变体，`unknown` 只是不可达兜底）。
#[must_use]
pub(crate) fn lane_write_mode_name(mode: AutomationWriteMode) -> &'static str {
    LANE_WRITE_MODE_TABLE
        .iter()
        .find(|(_, candidate)| *candidate == mode)
        .map(|(name, _)| *name)
        .unwrap_or("unknown")
}

/// `ops[].kind` 的**自动化点取走**形态名（写 [`Op::RemoveAutomationPoint`]）。
pub const REMOVE_AUTOMATION_POINT_KIND: &str = "removeAutomationPoint";

/// 点形态的**载荷对象**字段名（`ops[].point`，必填）。
pub const REMOVE_POINT_FIELD: &str = "point";

/// 点寻址的 **tick** 字段名（`ops[].point.tick`，与 [`REMOVE_POINT_ID_FIELD`] 恰好给一个）。
pub const REMOVE_POINT_TICK_FIELD: &str = "tick";

/// 点寻址的**显式身份**字段名（`ops[].point.pointId`，与 [`REMOVE_POINT_TICK_FIELD`] 恰好给一个）。
pub const REMOVE_POINT_ID_FIELD: &str = "pointId";

/// `ops[].point` 对象**允许**出现的全部键。
pub const REMOVE_POINT_FIELDS: [&str; 9] = [
    SET_AUTOMATION_LANE_FIELD,
    "edgeId",
    "slotIndex",
    "paramIndex",
    "macroIndex",
    "controller",
    "channel",
    REMOVE_POINT_TICK_FIELD,
    REMOVE_POINT_ID_FIELD,
];

/// 泳道**寻址**字段（[`SET_AUTOMATION_LANE_FIELDS`] 的前七个）。
pub const LANE_TARGET_FIELDS: [&str; 7] = [
    SET_AUTOMATION_LANE_FIELD,
    "edgeId",
    "slotIndex",
    "paramIndex",
    "macroIndex",
    "controller",
    "channel",
];

/// `removeAutomationPoint` 的**操作对象**允许出现的全部键（判别键 + 载荷对象）。
pub const REMOVE_POINT_OP_FIELDS: [&str; 3] = ["kind", REMOVE_POINT_FIELD, LANE_OP_TRACK_FIELD];

/// `ops[].kind` 的**片段池取走**形态名（写 [`Op::RemoveClip`]）。
pub const REMOVE_ASSET_KIND: &str = "removeAsset";

/// 取走资产索引项形态的**寻址**字段名（`ops[].assetHash`）。
pub const REMOVE_ASSET_HASH_FIELD: &str = "assetHash";

/// 取走资产索引项形态允许出现的**全部**键（判别键 + 一个寻址）。
pub const REMOVE_ASSET_FIELDS: [&str; 2] = ["kind", REMOVE_ASSET_HASH_FIELD];

/// `ops[].kind` 的**改资产索引项**形态名（写 [`Op::SetAsset`]，**更新**语义）。
pub const SET_ASSET_KIND: &str = "setAsset";

/// 改资产形态的**可改字段**：许可标识（`ops[].license`）。
pub const SET_ASSET_LICENSE_FIELD: &str = "license";

/// 改资产形态的**可改字段**：原路径留痕（`ops[].originalPath`）。
pub const SET_ASSET_ORIGINAL_PATH_FIELD: &str = "originalPath";

/// 改资产形态允许出现的**全部**键（判别键 + 寻址 + 两个可改字段）。
pub const SET_ASSET_FIELDS: [&str; 4] = [
    "kind",
    REMOVE_ASSET_HASH_FIELD,
    SET_ASSET_LICENSE_FIELD,
    SET_ASSET_ORIGINAL_PATH_FIELD,
];

/// 一个资产索引项的**逐键覆盖**（`None` = 调用方没提这个键 ⇒ 保留现值）。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AssetPatch {
    /// 许可标识（`None` = 保留现值）。
    pub license: Option<String>,
    /// 原路径留痕（`None` = 保留现值）。
    pub original_path: Option<String>,
}

impl AssetPatch {
    /// 该覆盖是否一个键都没提（`true` ⇒ 结果必然等于基础，是一次无操作）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.license.is_none() && self.original_path.is_none()
    }

    /// 把覆盖施加到一条**基础**索引项上。
    #[must_use]
    pub fn apply_to(&self, base: &yeban_model::AssetMetadata) -> yeban_model::AssetMetadata {
        let mut asset = base.clone();
        if let Some(license) = &self.license {
            asset.license.clone_from(license);
        }
        if let Some(path) = &self.original_path {
            asset.original_path.clone_from(path);
        }
        asset
    }
}

/// `ops[].kind` 的**取走片段池条目**形态名（写 [`Op::RemoveClip`]）。
pub const REMOVE_CLIP_KIND: &str = "removeClip";

/// 池级形态的**操作对象**允许出现的全部键（只有判别键 —— 载荷是**空**的）。
pub const REMOVE_CLIP_FIELDS: [&str; 1] = ["kind"];

/// `ops[].kind` 的**路由边增益**形态名（写 [`Op::SetRoutingGain`]）。
pub const SET_ROUTING_GAIN_KIND: &str = "setRoutingGain";

/// **路由边**的寻址字段名（`ops[].edgeId`，必填）。
pub const ROUTING_EDGE_FIELD: &str = "edgeId";

/// **路由节点**的寻址字段名（`ops[].nodeId`，必填）。
pub const ROUTING_NODE_FIELD: &str = "nodeId";

/// 路由边增益形态的**寻址**字段名（= [`ROUTING_EDGE_FIELD`]，同一个字面量）。
pub const SET_ROUTING_GAIN_EDGE_FIELD: &str = ROUTING_EDGE_FIELD;

/// 路由边增益形态的**新值**字段名（`ops[].value`，必填，数字**或** `null`）。
pub const SET_ROUTING_GAIN_VALUE_FIELD: &str = "value";

/// 路由边增益形态允许出现的**全部**键（判别键 + 寻址键 + 新值键）。
pub const SET_ROUTING_GAIN_FIELDS: [&str; 3] = [
    "kind",
    SET_ROUTING_GAIN_EDGE_FIELD,
    SET_ROUTING_GAIN_VALUE_FIELD,
];

/// `ops[].kind` 的**断开路由边**形态名（写 [`Op::DisconnectRouting`]）。
pub const DISCONNECT_ROUTING_KIND: &str = "disconnectRouting";

/// 断开路由边形态允许出现的**全部**键（判别键 + 寻址键）。
pub const DISCONNECT_ROUTING_FIELDS: [&str; 2] = ["kind", ROUTING_EDGE_FIELD];

/// `ops[].kind` 的**设置速度**形态名（写 [`Op::SetTempo`]）。
pub const SET_TEMPO_KIND: &str = "setTempo";

/// 设置速度形态的**新速度**字段名（`ops[].bpm`，必填，数字）。
pub const SET_TEMPO_BPM_FIELD: &str = "bpm";

/// 设置速度形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_TEMPO_FIELDS: [&str; 2] = ["kind", SET_TEMPO_BPM_FIELD];

/// `ops[].kind` 的**设置署名**形态名（写 [`Op::SetAuthor`]）。
pub const SET_AUTHOR_KIND: &str = "setAuthor";

/// 设置署名形态的**新署名**字段名（`ops[].author`，必填，字符串）。
pub const SET_AUTHOR_AUTHOR_FIELD: &str = "author";

/// 设置署名形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_AUTHOR_FIELDS: [&str; 2] = ["kind", SET_AUTHOR_AUTHOR_FIELD];

/// `ops[].kind` 的**设置标题**形态名（写 [`Op::SetTitle`]）。
pub const SET_TITLE_KIND: &str = "setTitle";

/// 设置标题形态的**新标题**字段名（`ops[].title`，必填，字符串）。
pub const SET_TITLE_TITLE_FIELD: &str = "title";

/// 设置标题形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_TITLE_FIELDS: [&str; 2] = ["kind", SET_TITLE_TITLE_FIELD];

/// `ops[].kind` 的**整体替换歌词时间轴**形态名（写 [`Op::SetLyrics`]）。
pub const SET_LYRICS_KIND: &str = "setLyrics";

/// 歌词形态的**行数组**字段名（`ops[].lines`，形态一必填，`[{startTick, text}]`）。
pub const SET_LYRICS_LINES_FIELD: &str = "lines";

/// 歌词形态的 **LRC 文本**字段名（`ops[].lrcText`，形态二必填，字符串）。
pub const SET_LYRICS_LRC_FIELD: &str = "lrcText";

/// 歌词形态允许出现的**全部**键（判别键 + 两个互斥载荷键）。
pub const SET_LYRICS_FIELDS: [&str; 3] = ["kind", SET_LYRICS_LINES_FIELD, SET_LYRICS_LRC_FIELD];

/// 歌词行对象的**起始 tick**字段名（`ops[].lines[].startTick`，必填，非负整数）。
pub const LYRIC_LINE_START_TICK_FIELD: &str = "startTick";

/// 歌词行对象的**整行文本**字段名（`ops[].lines[].text`，必填，字符串）。
pub const LYRIC_LINE_TEXT_FIELD: &str = "text";

/// 歌词行对象允许出现的**全部**键。
pub const LYRIC_LINE_FIELDS: [&str; 2] = [LYRIC_LINE_START_TICK_FIELD, LYRIC_LINE_TEXT_FIELD];

/// `ops[].kind` 的**设置工程拍号**形态名（写 [`Op::SetTimeSignature`]）。
pub const SET_TIME_SIGNATURE_KIND: &str = "setTimeSignature";

/// 设置拍号形态的**新拍号**字段名（`ops[].timeSignature`，必填，`"N/D"` 文本或
pub const SET_TIME_SIGNATURE_FIELD: &str = TIME_SIGNATURE_PARAM;

/// 设置拍号形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_TIME_SIGNATURE_FIELDS: [&str; 2] = ["kind", SET_TIME_SIGNATURE_FIELD];

/// `ops[].kind` 的**设置工程调号**形态名（写 [`Op::SetKeySignature`]）。
pub const SET_KEY_SIGNATURE_KIND: &str = "setKeySignature";

/// 设置调号形态的**新调号**字段名（`ops[].keySignature`，必填，对象或 `null`）。
pub const SET_KEY_SIGNATURE_FIELD: &str = "keySignature";

/// 设置调号形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_KEY_SIGNATURE_FIELDS: [&str; 2] = ["kind", SET_KEY_SIGNATURE_FIELD];

/// 调号对象里的**升降号数量**字段名（`ops[].keySignature.sharpsFlats`，必填，整数 `-7..=7`）。
pub const KEY_SIGNATURE_SHARPS_FLATS_FIELD: &str = "sharpsFlats";

/// 调号对象里的**调式**字段名（`ops[].keySignature.isMinor`，必填，布尔值）。
pub const KEY_SIGNATURE_IS_MINOR_FIELD: &str = "isMinor";

/// 调号对象允许出现的**全部**键。
pub const KEY_SIGNATURE_FIELDS: [&str; 2] = [
    KEY_SIGNATURE_SHARPS_FLATS_FIELD,
    KEY_SIGNATURE_IS_MINOR_FIELD,
];

/// `ops[].kind` 的**速度映射点**形态名（写 [`Op::SetTempoPoint`]）。
pub const SET_TEMPO_POINT_KIND: &str = "setTempoPoint";

/// 速度映射点形态的**映射点位置**字段名（`ops[].tick`，必填，整数 ≥ 1）。
pub const SET_TEMPO_POINT_TICK_FIELD: &str = "tick";

/// 速度映射点形态的**新速度**字段名（`ops[].bpm`，必填，数字或 `null`）。
pub const SET_TEMPO_POINT_BPM_FIELD: &str = SET_TEMPO_BPM_FIELD;

/// 速度映射点形态允许出现的**全部**键（判别键 + 两个必填）。
pub const SET_TEMPO_POINT_FIELDS: [&str; 3] = [
    "kind",
    SET_TEMPO_POINT_TICK_FIELD,
    SET_TEMPO_POINT_BPM_FIELD,
];

/// `ops[].kind` 的**拍号映射点**形态名（写 [`Op::SetTimeSignaturePoint`]）。
pub const SET_TIME_SIGNATURE_POINT_KIND: &str = "setTimeSignaturePoint";

/// 拍号映射点形态的**映射点位置**字段名（`ops[].tick`，必填，整数 ≥ 1）。
pub const SET_TIME_SIGNATURE_POINT_TICK_FIELD: &str = "tick";

/// 拍号映射点形态的**新拍号**字段名（`ops[].timeSignature`，必填，`"N/D"` 文本、
pub const SET_TIME_SIGNATURE_POINT_TS_FIELD: &str = SET_TIME_SIGNATURE_FIELD;

/// 拍号映射点形态允许出现的**全部**键（判别键 + 两个必填）。
pub const SET_TIME_SIGNATURE_POINT_FIELDS: [&str; 3] = [
    "kind",
    SET_TIME_SIGNATURE_POINT_TICK_FIELD,
    SET_TIME_SIGNATURE_POINT_TS_FIELD,
];

/// `ops[].kind` 的**设置音轨名**形态名（写 [`Op::SetTrackName`]）。
pub const SET_TRACK_NAME_KIND: &str = "setTrackName";

/// 设置音轨名形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_TRACK_NAME_TRACK_FIELD: &str = "trackId";

/// 设置音轨名形态的**新名字**字段名（`ops[].name`，必填，字符串）。
pub const SET_TRACK_NAME_NAME_FIELD: &str = "name";

/// 设置音轨名形态允许出现的**全部**键（判别键 + 一个必填）。
pub const SET_TRACK_NAME_FIELDS: [&str; 3] = [
    "kind",
    SET_TRACK_NAME_TRACK_FIELD,
    SET_TRACK_NAME_NAME_FIELD,
];

/// `ops[].kind` 的**设置片段名**形态名（写 [`Op::SetClipName`]）。
pub const SET_CLIP_NAME_KIND: &str = "setClipName";

/// 设置片段名形态的**目标片段**字段名（`ops[].clipId`，必填，ULID）。
pub const SET_CLIP_NAME_CLIP_FIELD: &str = "clipId";

/// 设置片段名形态的**新名字**字段名（`ops[].name`，必填，字符串）。
pub const SET_CLIP_NAME_NAME_FIELD: &str = "name";

/// 设置片段名形态允许出现的**全部**键（判别键 + 两个必填）。
pub const SET_CLIP_NAME_FIELDS: [&str; 3] =
    ["kind", SET_CLIP_NAME_CLIP_FIELD, SET_CLIP_NAME_NAME_FIELD];

/// `ops[].kind` 的**设置音频片段增益**形态名（写 [`Op::SetClipGain`]）。
pub const SET_CLIP_GAIN_KIND: &str = "setClipGain";

/// 设置片段增益形态的**目标片段**字段名（`ops[].clipId`，必填，ULID）。
pub const SET_CLIP_GAIN_CLIP_FIELD: &str = SET_CLIP_NAME_CLIP_FIELD;

/// 设置片段增益形态的**新增益**字段名（`ops[].gainDb`，必填，数字，单位 dB）。
pub const SET_CLIP_GAIN_GAIN_FIELD: &str = "gainDb";

/// 设置片段增益形态允许出现的**全部**键（判别键 + 两个必填）。
pub const SET_CLIP_GAIN_FIELDS: [&str; 3] =
    ["kind", SET_CLIP_GAIN_CLIP_FIELD, SET_CLIP_GAIN_GAIN_FIELD];

/// `ops[].kind` 的**设置音频片段混音附加参数**形态名（写 [`Op::SetClipAudioExtras`]）。
pub const SET_CLIP_AUDIO_EXTRAS_KIND: &str = "setClipAudioExtras";

/// 附加参数形态的**目标片段**字段（`ops[].clipId`，必填，ULID）。
pub const SET_CLIP_AUDIO_EXTRAS_CLIP_FIELD: &str = SET_CLIP_NAME_CLIP_FIELD;
/// 附加参数形态的**反转**字段（`ops[].reverse`，可选布尔，缺省 false）。
pub const SET_CLIP_AUDIO_EXTRAS_REVERSE_FIELD: &str = "reverse";
/// 附加参数形态的**声像**字段（`ops[].pan`，可选数字，缺省 0.0）。
pub const SET_CLIP_AUDIO_EXTRAS_PAN_FIELD: &str = "pan";
/// 附加参数形态的**混响送量**字段（`ops[].sendDb`，可选数字，缺省 -60.0）。
pub const SET_CLIP_AUDIO_EXTRAS_SEND_FIELD: &str = "sendDb";
/// 附加参数形态的**弹性拉伸比**字段（`ops[].stretchRatio`，可选 0.25..=4.0，缺省保留原值）。
pub const SET_CLIP_AUDIO_EXTRAS_STRETCH_FIELD: &str = "stretchRatio";
/// 附加参数形态的**音高移动**字段（`ops[].pitchShiftCents`，可选 ±1200 音分，缺省保留原值）。
pub const SET_CLIP_AUDIO_EXTRAS_PITCH_FIELD: &str = "pitchShiftCents";

/// 附加参数形态允许出现的**全部**键。
pub const SET_CLIP_AUDIO_EXTRAS_FIELDS: [&str; 7] = [
    "kind",
    SET_CLIP_AUDIO_EXTRAS_CLIP_FIELD,
    SET_CLIP_AUDIO_EXTRAS_REVERSE_FIELD,
    SET_CLIP_AUDIO_EXTRAS_PAN_FIELD,
    SET_CLIP_AUDIO_EXTRAS_SEND_FIELD,
    SET_CLIP_AUDIO_EXTRAS_STRETCH_FIELD,
    SET_CLIP_AUDIO_EXTRAS_PITCH_FIELD,
];

/// `ops[].kind` 的**设置卷积设备真实 IR 资产**形态名（写 [`Op::SetDeviceIrAsset`]）。
pub const SET_DEVICE_IR_ASSET_KIND: &str = "setDeviceIrAsset";
/// 真实 IR 形态的**资产哈希**字段（`ops[].irAsset`，字符串；`null` = 回退合成 IR）。
pub const SET_DEVICE_IR_ASSET_FIELD: &str = "irAsset";
/// 真实 IR 形态允许出现的**全部**键（复用 setDeviceName 的 track/device 字段）。
pub const SET_DEVICE_IR_ASSET_FIELDS: [&str; 4] = [
    "kind",
    DEVICE_TRACK_FIELD,
    DEVICE_ID_FIELD,
    SET_DEVICE_IR_ASSET_FIELD,
];

/// `ops[].kind` 的**设置设备名**形态名（写 [`Op::SetDeviceName`]）。
pub const SET_DEVICE_NAME_KIND: &str = "setDeviceName";

/// 设置设备名形态的**新名字**字段名（`ops[].name`，必填，字符串）。
pub const SET_DEVICE_NAME_NAME_FIELD: &str = "name";

/// 设置设备名形态允许出现的**全部**键（判别键 + 目标音轨 + 目标设备 + 新名字）。
pub const SET_DEVICE_NAME_FIELDS: [&str; 4] = [
    "kind",
    DEVICE_TRACK_FIELD,
    DEVICE_ID_FIELD,
    SET_DEVICE_NAME_NAME_FIELD,
];

/// `ops[].kind` 的**切换设备旁通**形态名（写 [`Op::SetDeviceBypassed`]）。
pub const SET_DEVICE_BYPASSED_KIND: &str = "setDeviceBypassed";

/// 切换设备旁通形态的**目标旁通态**字段名（`ops[].bypassed`，必填，布尔）。
pub const SET_DEVICE_BYPASSED_BYPASSED_FIELD: &str = "bypassed";

/// 切换设备旁通形态允许出现的**全部**键（判别键 + 目标音轨 + 目标设备 + 旁通态）。
pub const SET_DEVICE_BYPASSED_FIELDS: [&str; 4] = [
    "kind",
    DEVICE_TRACK_FIELD,
    DEVICE_ID_FIELD,
    SET_DEVICE_BYPASSED_BYPASSED_FIELD,
];

/// `ops[].kind` 的**切换摆放静音**形态名（写 [`Op::SetClipPlacementMuted`]）。
pub const SET_CLIP_PLACEMENT_MUTED_KIND: &str = "setClipPlacementMuted";

/// 切换摆放静音形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_MUTED_TRACK_FIELD: &str = "trackId";

/// 切换摆放静音形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_MUTED_PLACEMENT_FIELD: &str = "placementId";

/// 切换摆放静音形态的**目标静音态**字段名（`ops[].muted`，必填，布尔）。
pub const SET_CLIP_PLACEMENT_MUTED_MUTED_FIELD: &str = "muted";

/// 切换摆放静音形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 静音态）。
pub const SET_CLIP_PLACEMENT_MUTED_FIELDS: [&str; 4] = [
    "kind",
    SET_CLIP_PLACEMENT_MUTED_TRACK_FIELD,
    SET_CLIP_PLACEMENT_MUTED_PLACEMENT_FIELD,
    SET_CLIP_PLACEMENT_MUTED_MUTED_FIELD,
];

/// `ops[].kind` 的**切换摆放独奏**形态名（写 [`Op::SetClipPlacementSolo`]）。
pub const SET_CLIP_PLACEMENT_SOLO_KIND: &str = "setClipPlacementSolo";
/// 切换摆放独奏形态的**目标音轨**字段名。
pub const SET_CLIP_PLACEMENT_SOLO_TRACK_FIELD: &str = "trackId";
/// 切换摆放独奏形态的**目标摆放**字段名。
pub const SET_CLIP_PLACEMENT_SOLO_PLACEMENT_FIELD: &str = "placementId";
/// 切换摆放独奏形态的**目标独奏态**字段名。
pub const SET_CLIP_PLACEMENT_SOLO_SOLO_FIELD: &str = "solo";
/// 切换摆放独奏形态允许出现的全部键。
pub const SET_CLIP_PLACEMENT_SOLO_FIELDS: [&str; 5] = [
    "kind",
    SET_CLIP_PLACEMENT_SOLO_TRACK_FIELD,
    SET_CLIP_PLACEMENT_SOLO_PLACEMENT_FIELD,
    "placementIds",
    SET_CLIP_PLACEMENT_SOLO_SOLO_FIELD,
];

/// `ops[].kind` 的**设置摆放循环**形态名（写 [`Op::SetClipPlacementLoop`]，`#336`）。
pub const SET_CLIP_PLACEMENT_LOOP_KIND: &str = "setClipPlacementLoop";

/// 设置摆放循环形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_LOOP_TRACK_FIELD: &str = "trackId";

/// 设置摆放循环形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_LOOP_PLACEMENT_FIELD: &str = "placementId";

/// 设置摆放循环形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 三项循环配置）。
pub const SET_CLIP_PLACEMENT_LOOP_FIELDS: [&str; 6] = [
    "kind",
    SET_CLIP_PLACEMENT_LOOP_TRACK_FIELD,
    SET_CLIP_PLACEMENT_LOOP_PLACEMENT_FIELD,
    LOOP_ENABLED_FIELD,
    LOOP_START_TICK_FIELD,
    LOOP_END_TICK_FIELD,
];

/// `ops[].kind` 的**设置音轨色标**形态名（写 [`Op::SetTrackColor`]）。
pub const SET_TRACK_COLOR_KIND: &str = "setTrackColor";

/// 设置音轨色标形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_TRACK_COLOR_TRACK_FIELD: &str = "trackId";

/// 设置音轨色标形态的**色标**字段名（`ops[].color`，**必填**，非空字符串或 `null`）。
pub const SET_TRACK_COLOR_COLOR_FIELD: &str = "color";

/// 设置音轨色标形态允许出现的**全部**键（判别键 + 目标音轨 + 色标）。
pub const SET_TRACK_COLOR_FIELDS: [&str; 3] = [
    "kind",
    SET_TRACK_COLOR_TRACK_FIELD,
    SET_TRACK_COLOR_COLOR_FIELD,
];

/// `ops[].kind` 的**绑定采样器**形态名（写 [`Op::SetTrackSampler`]，⭐ 任务单 `#221`）。
pub const SET_TRACK_SAMPLER_KIND: &str = "setTrackSampler";

/// 绑定采样器形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_TRACK_SAMPLER_TRACK_FIELD: &str = "trackId";

/// 绑定采样器形态的**采样器**字段名（`ops[].sampler`，**必填**）。
pub const SET_TRACK_SAMPLER_SAMPLER_FIELD: &str = "sampler";

/// 对象形 `sampler` 的**路径**键（`ops[].sampler.path`，对象形必填，非空字符串）。
pub const SET_TRACK_SAMPLER_PATH_FIELD: &str = "path";

/// 对象形 `sampler` 的**八度覆盖**键（`ops[].sampler.noteOctaveOverride`，
pub const SET_TRACK_SAMPLER_OCTAVE_OVERRIDE_FIELD: &str = "noteOctaveOverride";

/// 对象形 `sampler` 允许出现的**全部**键（路径 + 八度覆盖）。
pub const SET_TRACK_SAMPLER_OBJECT_FIELDS: [&str; 2] = [
    SET_TRACK_SAMPLER_PATH_FIELD,
    SET_TRACK_SAMPLER_OCTAVE_OVERRIDE_FIELD,
];

/// 绑定采样器形态允许出现的**全部**键（判别键 + 目标音轨 + 采样器路径）。
pub const SET_TRACK_SAMPLER_FIELDS: [&str; 3] = [
    "kind",
    SET_TRACK_SAMPLER_TRACK_FIELD,
    SET_TRACK_SAMPLER_SAMPLER_FIELD,
];

/// `ops[].kind` 的**设置摆放长度**形态名（写 [`Op::SetClipPlacementDuration`]）。
pub const SET_CLIP_PLACEMENT_DURATION_KIND: &str = "setClipPlacementDuration";

/// 设置摆放长度形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_DURATION_TRACK_FIELD: &str = "trackId";

/// 设置摆放长度形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_DURATION_PLACEMENT_FIELD: &str = "placementId";

/// 设置摆放长度形态的**长度**字段名（`ops[].durationTicks`，**必填**，非零整数）。
pub const SET_CLIP_PLACEMENT_DURATION_DURATION_FIELD: &str = "durationTicks";

/// 设置摆放长度形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 长度）。
pub const SET_CLIP_PLACEMENT_DURATION_FIELDS: [&str; 4] = [
    "kind",
    SET_CLIP_PLACEMENT_DURATION_TRACK_FIELD,
    SET_CLIP_PLACEMENT_DURATION_PLACEMENT_FIELD,
    SET_CLIP_PLACEMENT_DURATION_DURATION_FIELD,
];

/// `ops[].kind` 的**设置摆放淡入淡出**形态名（写 [`Op::SetClipPlacementFade`]）。
pub const SET_CLIP_PLACEMENT_FADE_KIND: &str = "setClipPlacementFade";

/// 设置摆放淡入淡出形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_FADE_TRACK_FIELD: &str = "trackId";

/// 设置摆放淡入淡出形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_FADE_PLACEMENT_FIELD: &str = "placementId";

/// 设置摆放淡入淡出形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 一对淡值）。
pub const SET_CLIP_PLACEMENT_FADE_FIELDS: [&str; 6] = [
    "kind",
    SET_CLIP_PLACEMENT_FADE_TRACK_FIELD,
    SET_CLIP_PLACEMENT_FADE_PLACEMENT_FIELD,
    "placementIds",
    FADE_IN_TICKS_FIELD,
    FADE_OUT_TICKS_FIELD,
];

/// `ops[].kind` 的**设置摆放舞台 cue 身份**形态名（写 [`Op::SetClipPlacementCue`]）。
pub const SET_CLIP_PLACEMENT_CUE_KIND: &str = "setPlacementCue";
/// 目标音轨（可选；省略时按全工程唯一 placementId 定位）。
pub const SET_CLIP_PLACEMENT_CUE_TRACK_FIELD: &str = "trackId";
/// 目标摆放身份（必填）。
pub const SET_CLIP_PLACEMENT_CUE_PLACEMENT_FIELD: &str = "placementId";
/// cue 名称字段。
pub const SET_CLIP_PLACEMENT_CUE_NAME_FIELD: &str = "name";
/// cue 号字段。
pub const SET_CLIP_PLACEMENT_CUE_NUMBER_FIELD: &str = "number";
/// cue 备注字段。
pub const SET_CLIP_PLACEMENT_CUE_NOTES_FIELD: &str = "notes";
/// cue standby 字段。
pub const SET_CLIP_PLACEMENT_CUE_STANDBY_FIELD: &str = "standby";
/// 显式覆盖既有 cue 的开关（默认 false：同 placement 改值须显式传 true）。
pub const SET_CLIP_PLACEMENT_CUE_OVERWRITE_FIELD: &str = "overwrite";
/// 允许的全部键。
pub const SET_CLIP_PLACEMENT_CUE_FIELDS: [&str; 8] = [
    "kind",
    SET_CLIP_PLACEMENT_CUE_TRACK_FIELD,
    SET_CLIP_PLACEMENT_CUE_PLACEMENT_FIELD,
    SET_CLIP_PLACEMENT_CUE_NAME_FIELD,
    SET_CLIP_PLACEMENT_CUE_NUMBER_FIELD,
    SET_CLIP_PLACEMENT_CUE_NOTES_FIELD,
    SET_CLIP_PLACEMENT_CUE_STANDBY_FIELD,
    SET_CLIP_PLACEMENT_CUE_OVERWRITE_FIELD,
];

/// `ops[].kind` 的**设置摆放偏移**形态名（写 [`Op::SetClipPlacementOffset`]）。
pub const SET_CLIP_PLACEMENT_OFFSET_KIND: &str = "setClipPlacementOffset";

/// 设置摆放偏移形态的**目标音轨**字段名（`ops[].trackId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_OFFSET_TRACK_FIELD: &str = "trackId";

/// 设置摆放偏移形态的**目标摆放**字段名（`ops[].placementId`，必填，ULID）。
pub const SET_CLIP_PLACEMENT_OFFSET_PLACEMENT_FIELD: &str = "placementId";

/// 设置摆放偏移形态的**偏移**字段名（`ops[].offsetSamples`，**必填**，整数采样）。
pub const SET_CLIP_PLACEMENT_OFFSET_OFFSET_FIELD: &str = "offsetSamples";

/// 设置摆放偏移形态允许出现的**全部**键（判别键 + 目标音轨 + 目标摆放 + 偏移）。
pub const SET_CLIP_PLACEMENT_OFFSET_FIELDS: [&str; 4] = [
    "kind",
    SET_CLIP_PLACEMENT_OFFSET_TRACK_FIELD,
    SET_CLIP_PLACEMENT_OFFSET_PLACEMENT_FIELD,
    SET_CLIP_PLACEMENT_OFFSET_OFFSET_FIELD,
];

/// `ops[].kind` 的**整片段移调**形态名（`ADR-0034`：展开成 N 条 [`Op::MoveNote`]）。
pub const TRANSPOSE_CLIP_KIND: &str = "transposeClip";

/// 整片段移调形态的**半音增量**字段名（`ops[].deltaPitch`，**必填**，整数）。
pub const TRANSPOSE_CLIP_DELTA_FIELD: &str = "deltaPitch";

/// Optional selection filter accepted by clip-level MIDI transform ops.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteSelectionFilter {
    /// If `Some`, only notes whose `id` is in this set are transformed.
    pub note_ids: Option<BTreeSet<EntityId>>,
    /// If `Some`, only notes with `start_tick >= start_tick` are transformed.
    pub start_tick: Option<u64>,
    /// If `Some`, only notes with `start_tick < end_tick` are transformed.
    pub end_tick: Option<u64>,
}

impl NoteSelectionFilter {
    fn is_empty(&self) -> bool {
        self.note_ids.is_none() && self.start_tick.is_none() && self.end_tick.is_none()
    }

    fn matches(&self, note: &MidiNote) -> bool {
        if let Some(ids) = &self.note_ids
            && !ids.contains(&note.id)
        {
            return false;
        }
        if let Some(start) = self.start_tick
            && note.start_tick < start
        {
            return false;
        }
        if let Some(end) = self.end_tick
            && note.start_tick >= end
        {
            return false;
        }
        true
    }
}

/// `ops[].kind` 的**音阶吸附**形态名（服务端一次展开为少量 [`Op::MoveNote`]）。
pub const SCALE_SNAP_CLIP_KIND: &str = "scaleSnapClip";
/// `ops[].kind` 的**调式变换**形态名（把音符从 `fromMode` 音阶同度数映射到 `toMode`）。
pub const MODE_TRANSFORM_CLIP_KIND: &str = "modeTransformClip";

/// `scaleSnapClip` 允许出现的全部键。
pub const SCALE_SNAP_CLIP_FIELDS: [&str; 10] = [
    "kind",
    "root",
    "scale",
    "mode",
    "tiePolicy",
    "duplicatePolicy",
    "noteIds",
    "startTick",
    "endTick",
    "clipIds",
];
/// `modeTransformClip` 允许出现的全部键。
pub const MODE_TRANSFORM_CLIP_FIELDS: [&str; 12] = [
    "kind",
    "root",
    "fromMode",
    "toMode",
    "fromScale",
    "toScale",
    "tiePolicy",
    "duplicatePolicy",
    "noteIds",
    "startTick",
    "endTick",
    "clipIds",
];
/// 跨片段批量字段（`scaleSnapClip` / `modeTransformClip` 可选）。
pub const TRANSFORM_CLIP_IDS_FIELD: &str = "clipIds";

/// 受支持的调式/音阶（服务端统一词汇表，不接受任意字符串）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleKind {
    /// 大调（Ionian）。
    Major,
    /// 自然小调（Aeolian）。
    Minor,
    /// Dorian 调式。
    Dorian,
    /// Phrygian 调式。
    Phrygian,
    /// Lydian 调式。
    Lydian,
    /// Mixolydian 调式。
    Mixolydian,
    /// Locrian 调式。
    Locrian,
    /// 和声小调。
    HarmonicMinor,
    /// 旋律小调（上行）。
    MelodicMinor,
    /// 大调五声音阶。
    PentatonicMajor,
    /// 小调五声音阶。
    PentatonicMinor,
    /// 十二平均律半音阶。
    Chromatic,
}

impl ScaleKind {
    /// 解析调式名（大小写不敏感，兼容常见别名）。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "major" | "ionian" => Some(Self::Major),
            "minor" | "naturalminor" | "natural_minor" | "aeolian" => Some(Self::Minor),
            "dorian" => Some(Self::Dorian),
            "phrygian" => Some(Self::Phrygian),
            "lydian" => Some(Self::Lydian),
            "mixolydian" => Some(Self::Mixolydian),
            "locrian" => Some(Self::Locrian),
            "harmonicminor" | "harmonic_minor" => Some(Self::HarmonicMinor),
            "melodicminor" | "melodic_minor" => Some(Self::MelodicMinor),
            "pentatonicmajor" | "majorpentatonic" | "major_pentatonic" => {
                Some(Self::PentatonicMajor)
            }
            "pentatonicminor" | "minorpentatonic" | "minor_pentatonic" => {
                Some(Self::PentatonicMinor)
            }
            "chromatic" => Some(Self::Chromatic),
            _ => None,
        }
    }

    /// 规范名（回执与错误报文共用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Major => "major",
            Self::Minor => "minor",
            Self::Dorian => "dorian",
            Self::Phrygian => "phrygian",
            Self::Lydian => "lydian",
            Self::Mixolydian => "mixolydian",
            Self::Locrian => "locrian",
            Self::HarmonicMinor => "harmonicMinor",
            Self::MelodicMinor => "melodicMinor",
            Self::PentatonicMajor => "pentatonicMajor",
            Self::PentatonicMinor => "pentatonicMinor",
            Self::Chromatic => "chromatic",
        }
    }

    /// 相对主音的半音偏移（升序）。
    #[must_use]
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            Self::Major => &[0, 2, 4, 5, 7, 9, 11],
            Self::Minor => &[0, 2, 3, 5, 7, 8, 10],
            Self::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            Self::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            Self::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            Self::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            Self::Locrian => &[0, 1, 3, 5, 6, 8, 10],
            Self::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            Self::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
            Self::PentatonicMajor => &[0, 2, 4, 7, 9],
            Self::PentatonicMinor => &[0, 3, 5, 7, 10],
            Self::Chromatic => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        }
    }
}

/// 等距吸附/非调内音归位时的平局方向（服务端显式定义，不猜）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapTiePolicy {
    /// 等距时向下（低音）吸附。
    Down,
    /// 等距时向上（高音）吸附。
    Up,
}

impl SnapTiePolicy {
    /// 解析 tie 方向（down/lower/up/upper，大小写不敏感）。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "down" | "lower" => Some(Self::Down),
            "up" | "upper" => Some(Self::Up),
            _ => None,
        }
    }

    /// 规范名（回执与错误报文共用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
        }
    }
}

/// 吸附/变换后同一 `(tick, pitch)` 出现重复音时的服务端策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformDuplicatePolicy {
    /// 保留所有声部（默认；响应摘要报 duplicatePitchTickCount）。
    Keep,
    /// 同 `(tick, pitch)` 只保留力度最高者，其余删除（同力度按 noteId 小者保留）。
    DropQuietest,
}

impl TransformDuplicatePolicy {
    /// 解析重复音策略（keep/dropQuietest，大小写不敏感）。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "keep" => Some(Self::Keep),
            "dropquietest" | "drop_quietest" => Some(Self::DropQuietest),
            _ => None,
        }
    }

    /// 规范名（回执与错误报文共用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::DropQuietest => "dropQuietest",
        }
    }
}

/// Optional note selection filter fields shared by clip-level transforms.
pub const SELECTION_NOTE_IDS_FIELD: &str = "noteIds";
/// Optional inclusive start tick filter for clip-level transforms.
pub const SELECTION_START_TICK_FIELD: &str = "startTick";
/// Optional exclusive end tick filter for clip-level transforms.
pub const SELECTION_END_TICK_FIELD: &str = "endTick";

/// Parse optional `noteIds` / `startTick` / `endTick` selection filter fields.
/// `owner` is the enclosing op kind, used to keep validation field paths
/// attributed to the op the caller actually submitted.
fn parse_selection_filter(
    object: &Map<String, Value>,
    owner: &str,
) -> Result<NoteSelectionFilter, Fault> {
    let note_ids = match object.get(SELECTION_NOTE_IDS_FIELD) {
        // T-FIX-2021066: only an omitted field selects the whole clip; an
        // explicit null (or any non-array) is rejected below, never
        // silently treated as select-all.
        None => None,
        Some(Value::Array(items)) => {
            let mut set = BTreeSet::new();
            let mut duplicates: Vec<String> = Vec::new();
            for item in items {
                let text = item.as_str().ok_or_else(|| {
                    Fault::invalid_param_msg("`noteIds` entries must be ULID strings")
                })?;
                let id = text
                    .parse::<EntityId>()
                    .map_err(|_| Fault::invalid_param_msg(format!("invalid noteId: {text}")))?;
                if !set.insert(id)
                    && !duplicates
                        .iter()
                        .any(|dup| dup == &id.to_canonical_string())
                {
                    duplicates.push(id.to_canonical_string());
                }
            }
            if !duplicates.is_empty() {
                return Err(fault_json!(
                    invalid_param,
                    format!(
                        "`noteIds` 选区含 {} 个重复音符 id（重复项不会静默去重）",
                        duplicates.len()
                    ),
                    "field": SELECTION_NOTE_IDS_FIELD,
                    "reason": "duplicateSelectionNoteIds",
                    "duplicateNoteIds": duplicates,
                    "hint": "每个音符 id 在 `noteIds` 里只出现一次；重复项请合并后重试",
                ));
            }
            Some(set)
        }
        Some(other) => {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "`noteIds` 必须是 ULID 字符串数组（省略 = 全选），实际收到 {}",
                    bounded_value_echo(other)
                ),
                "field": SELECTION_NOTE_IDS_FIELD,
                "reason": "selectionNoteIdsMustBeArray",
                "stateChanged": false,
                "hint": "省略 `noteIds` 表示全选；只处理部分音符时传 ULID 字符串数组，不要传 null",
            ));
        }
    };
    let start_tick = read_optional_u64_in(object, owner, SELECTION_START_TICK_FIELD)?;
    let end_tick = read_optional_u64_in(object, owner, SELECTION_END_TICK_FIELD)?;
    if let (Some(start), Some(end)) = (start_tick, end_tick)
        && start >= end
    {
        let start_path = format!("{owner}.{SELECTION_START_TICK_FIELD}");
        let end_path = format!("{owner}.{SELECTION_END_TICK_FIELD}");
        return Err(fault_json!(
            invalid_param,
            format!("`{start_path}` ({start}) must be less than `{end_path}` ({end})"),
            "reason": "invalidSelectionRange",
            "field": start_path,
            "path": start_path,
            "stateChanged": false,
        ));
    }
    Ok(NoteSelectionFilter {
        note_ids,
        start_tick,
        end_tick,
    })
}

/// Validate that every explicitly selected `noteIds` entry exists in the target clip(s).
/// Unknown ids are rejected loudly instead of silently partial-applying a selection.
fn validate_selection_note_ids(
    available: &BTreeSet<EntityId>,
    selection: &NoteSelectionFilter,
    clip_ids: &[EntityId],
) -> Result<(), Fault> {
    let Some(ids) = &selection.note_ids else {
        return Ok(());
    };
    let missing: Vec<String> = ids
        .iter()
        .filter(|id| !available.contains(id))
        .map(EntityId::to_canonical_string)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(fault_json!(
        invalid_param,
        format!(
            "选区 `noteIds` 含 {} 个不在目标片段里的音符 id: {}",
            missing.len(),
            missing.join(", ")
        ),
        "field": SELECTION_NOTE_IDS_FIELD,
        "reason": "selectionNoteIdsNotFound",
        "missingNoteIds": missing,
        "missingCount": missing.len(),
        "targetClipIds": clip_ids
            .iter()
            .map(EntityId::to_canonical_string)
            .collect::<Vec<_>>(),
        "hint": "选区里有已删除或跨片段的坏 id；请用 yeban_query_project 核对后只传现存音符 id",
    ))
}

fn parse_root_pitch_class(object: &Map<String, Value>) -> Result<u8, Fault> {
    let raw = object.get("root").ok_or_else(|| {
        fault_json!(
            invalid_param,
            "缺少必填字段 `root`（主音音级或音名，如 \"C\" / \"F#\" / \"Bb\" / 0..11）",
            "field": "root",
            "reason": "missingRootPitchClass",
            "allowed": ["C", "C#", "Db", "D", "D#", "Eb", "E", "F", "F#", "Gb", "G", "G#", "Ab", "A", "A#", "Bb", "B"],
        )
    })?;
    if let Some(number) = raw.as_u64() {
        if number <= 11 {
            return Ok(number as u8);
        }
        return Err(fault_json!(
            invalid_param,
            format!("`root` 音级 {number} 越界，必须是 0..=11 或音名"),
            "field": "root",
            "reason": "rootPitchClassOutOfRange",
            "min": 0,
            "max": 11,
            "received": number,
        ));
    }
    let Some(text) = raw.as_str() else {
        return Err(fault_json!(
            invalid_param,
            "`root` 必须是音名（如 C / F# / Bb）或 0..=11 的整数",
            "field": "root",
            "reason": "invalidRootPitchClass",
            "received": raw.clone(),
        ));
    };
    let key = text.trim().to_ascii_lowercase();
    let pitch = match key.as_str() {
        "c" | "b#" => 0,
        "c#" | "db" => 1,
        "d" => 2,
        "d#" | "eb" => 3,
        "e" | "fb" => 4,
        "f" | "e#" => 5,
        "f#" | "gb" => 6,
        "g" => 7,
        "g#" | "ab" => 8,
        "a" => 9,
        "a#" | "bb" => 10,
        "b" | "cb" => 11,
        _ => {
            return Err(fault_json!(
                invalid_param,
                format!("未知主音 `{text}`；支持 C..B 与 #/b 变音（0..=11）"),
                "field": "root",
                "reason": "invalidRootPitchClass",
                "received": text,
                "allowed": ["C", "C#", "Db", "D", "D#", "Eb", "E", "F", "F#", "Gb", "G", "G#", "Ab", "A", "A#", "Bb", "B"],
            ));
        }
    };
    Ok(pitch)
}

fn parse_scale_kind_text(text: &str, field: &str) -> Result<ScaleKind, Fault> {
    ScaleKind::parse(text).ok_or_else(|| {
        fault_json!(
            invalid_param,
            format!(
                "`{field}` 不是支持的调式/音阶 `{text}`；支持 major/minor/dorian/phrygian/lydian/mixolydian/locrian/harmonicMinor/melodicMinor/pentatonicMajor/pentatonicMinor/chromatic"
            ),
            "field": field,
            "reason": "unknownScaleKind",
            "received": text,
            "allowedScales": [
                "major", "minor", "dorian", "phrygian", "lydian", "mixolydian",
                "locrian", "harmonicMinor", "melodicMinor", "pentatonicMajor",
                "pentatonicMinor", "chromatic"
            ],
        )
    })
}

fn parse_scale_or_mode(
    object: &Map<String, Value>,
    primary: &str,
    alias: &str,
) -> Result<ScaleKind, Fault> {
    let a = object.get(primary).and_then(Value::as_str);
    let b = object.get(alias).and_then(Value::as_str);
    if object
        .get(primary)
        .is_some_and(|v| !v.is_null() && v.as_str().is_none())
    {
        return Err(fault_json!(
            invalid_param,
            format!("`{primary}` 必须是字符串"),
            "field": primary,
            "reason": "scaleMustBeString",
        ));
    }
    if object
        .get(alias)
        .is_some_and(|v| !v.is_null() && v.as_str().is_none())
    {
        return Err(fault_json!(
            invalid_param,
            format!("`{alias}` 必须是字符串"),
            "field": alias,
            "reason": "scaleMustBeString",
        ));
    }
    match (a, b) {
        (None, None) => Err(fault_json!(
            invalid_param,
            format!("缺少必填字段 `{primary}`（可用别名 `{alias}`）"),
            "field": primary,
            "reason": "missingScaleKind",
            "allowedScales": [
                "major", "minor", "dorian", "phrygian", "lydian", "mixolydian",
                "locrian", "harmonicMinor", "melodicMinor", "pentatonicMajor",
                "pentatonicMinor", "chromatic"
            ],
        )),
        (Some(text), None) => parse_scale_kind_text(text, primary),
        (None, Some(text)) => parse_scale_kind_text(text, alias),
        (Some(left), Some(right)) => {
            let left_kind = parse_scale_kind_text(left, primary)?;
            let right_kind = parse_scale_kind_text(right, alias)?;
            if left_kind != right_kind {
                return Err(fault_json!(
                    invalid_param,
                    format!("`{primary}` ({left}) 与 `{alias}` ({right}) 自相矛盾"),
                    "field": primary,
                    "reason": "conflictingScaleAliases",
                    "primary": left,
                    "alias": right,
                ));
            }
            Ok(left_kind)
        }
    }
}

fn parse_tie_policy(object: &Map<String, Value>) -> Result<SnapTiePolicy, Fault> {
    match read_optional_string(object, "tiePolicy")? {
        None => Ok(SnapTiePolicy::Down),
        Some(text) => SnapTiePolicy::parse(&text).ok_or_else(|| {
            fault_json!(
                invalid_param,
                format!("`tiePolicy` 必须是 \"down\" 或 \"up\"，实际收到 \"{text}\""),
                "field": "tiePolicy",
                "reason": "invalidTiePolicy",
                "received": text,
                "allowed": ["down", "up"],
            )
        }),
    }
}

fn parse_duplicate_policy(object: &Map<String, Value>) -> Result<TransformDuplicatePolicy, Fault> {
    match read_optional_string(object, "duplicatePolicy")? {
        None => Ok(TransformDuplicatePolicy::Keep),
        Some(text) => TransformDuplicatePolicy::parse(&text).ok_or_else(|| {
            fault_json!(
                invalid_param,
                format!("`duplicatePolicy` 必须是 \"keep\" 或 \"dropQuietest\"，实际收到 \"{text}\""),
                "field": "duplicatePolicy",
                "reason": "invalidDuplicatePolicy",
                "received": text,
                "allowed": ["keep", "dropQuietest"],
            )
        }),
    }
}

fn parse_clip_ids(object: &Map<String, Value>) -> Result<Option<Vec<EntityId>>, Fault> {
    let raw = some_or_return!(object.get(TRANSFORM_CLIP_IDS_FIELD), Ok(None));
    if raw.is_null() {
        return Ok(None);
    }
    let items = raw.as_array().ok_or_else(|| {
        fault_json!(
            invalid_param,
            "`clipIds` must be an array of ULID strings",
            "field": TRANSFORM_CLIP_IDS_FIELD,
            "reason": "clipIdsMustBeArray",
        )
    })?;
    if items.is_empty() {
        return Err(fault_json!(
            invalid_param,
            "`clipIds` 不得为空数组；省略则处理顶层 `clipId`",
            "field": TRANSFORM_CLIP_IDS_FIELD,
            "reason": "emptyClipIds",
        ));
    }
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let text = item.as_str().ok_or_else(|| {
            fault_json!(
                invalid_param,
                "`clipIds` entries must be ULID strings",
                "field": TRANSFORM_CLIP_IDS_FIELD,
                "reason": "clipIdsEntryNotString",
            )
        })?;
        let id = text.parse::<EntityId>().map_err(|_| {
            fault_json!(
                invalid_param,
                format!("invalid clipId in `clipIds`: {text}"),
                "field": TRANSFORM_CLIP_IDS_FIELD,
                "reason": "invalidClipId",
                "received": text,
            )
        })?;
        if ids.contains(&id) {
            return Err(fault_json!(
                invalid_param,
                format!("`clipIds` 含重复片段 id: {id}"),
                "field": TRANSFORM_CLIP_IDS_FIELD,
                "reason": "duplicateClipIds",
                "clipId": id.to_canonical_string(),
                "hint": "每个 clipId 在 `clipIds` 里只出现一次",
            ));
        }
        ids.push(id);
    }
    Ok(Some(ids))
}

fn pitch_class_name(pitch_class: u8) -> &'static str {
    match pitch_class % 12 {
        0 => "C",
        1 => "C#",
        2 => "D",
        3 => "D#",
        4 => "E",
        5 => "F",
        6 => "F#",
        7 => "G",
        8 => "G#",
        9 => "A",
        10 => "A#",
        _ => "B",
    }
}

fn pitch_class_in_scale(pitch: u8, root: u8, scale: ScaleKind) -> bool {
    let offset = (pitch % 12 + 12 - root % 12) % 12;
    scale.intervals().contains(&offset)
}

fn snap_pitch_to_scale(pitch: u8, root: u8, scale: ScaleKind, tie: SnapTiePolicy) -> u8 {
    if pitch_class_in_scale(pitch, root, scale) {
        return pitch;
    }
    for distance in 1..=12u8 {
        let lower = i16::from(pitch) - i16::from(distance);
        let upper = i16::from(pitch) + i16::from(distance);
        let lower_ok = (0..=i16::from(MIDI_PITCH_MAX)).contains(&lower)
            && pitch_class_in_scale(lower as u8, root, scale);
        let upper_ok = (0..=i16::from(MIDI_PITCH_MAX)).contains(&upper)
            && pitch_class_in_scale(upper as u8, root, scale);
        match (lower_ok, upper_ok) {
            (true, true) => {
                return match tie {
                    SnapTiePolicy::Down => lower as u8,
                    SnapTiePolicy::Up => upper as u8,
                };
            }
            (true, false) => return lower as u8,
            (false, true) => return upper as u8,
            (false, false) => {}
        }
    }
    pitch
}

fn map_mode_pitch(
    pitch: u8,
    root: u8,
    from_mode: ScaleKind,
    to_mode: ScaleKind,
    tie: SnapTiePolicy,
) -> u8 {
    let snapped = snap_pitch_to_scale(pitch, root, from_mode, tie);
    let offset = (snapped % 12 + 12 - root % 12) % 12;
    let Some(degree) = from_mode
        .intervals()
        .iter()
        .position(|&interval| interval == offset)
    else {
        return snapped;
    };
    let Some(&to_interval) = to_mode.intervals().get(degree) else {
        return snapped;
    };
    let base = i16::from(snapped) - i16::from(offset);
    (base + i16::from(to_interval)).clamp(0, i16::from(MIDI_PITCH_MAX)) as u8
}

struct PitchTransformPlan {
    ops: Vec<NoteOp>,
    summary: Value,
}

fn plan_pitch_transform(
    project: &YebanProjectV1,
    current_clip_id: &EntityId,
    op: &NoteOp,
) -> Result<Option<PitchTransformPlan>, Fault> {
    let (root, tie, duplicate_policy, selection, clip_ids, kind_specific) = match op {
        NoteOp::ScaleSnapClip {
            root_pitch_class,
            scale,
            tie_policy,
            duplicate_policy,
            selection,
            clip_ids,
        } => (
            *root_pitch_class,
            *tie_policy,
            *duplicate_policy,
            selection,
            clip_ids,
            serde_json::json!({
                "scale": scale.as_str(),
                "root": pitch_class_name(*root_pitch_class),
                "rootPitchClass": *root_pitch_class,
            }),
        ),
        NoteOp::ModeTransformClip {
            root_pitch_class,
            from_mode,
            to_mode,
            tie_policy,
            duplicate_policy,
            selection,
            clip_ids,
        } => (
            *root_pitch_class,
            *tie_policy,
            *duplicate_policy,
            selection,
            clip_ids,
            serde_json::json!({
                "fromMode": from_mode.as_str(),
                "toMode": to_mode.as_str(),
                "root": pitch_class_name(*root_pitch_class),
                "rootPitchClass": *root_pitch_class,
            }),
        ),
        _ => return Ok(None),
    };
    let targets: Vec<EntityId> = clip_ids.clone().unwrap_or_else(|| vec![*current_clip_id]);
    let mut clip_notes: Vec<(EntityId, &BTreeMap<EntityId, MidiNote>)> =
        Vec::with_capacity(targets.len());
    let mut available: BTreeSet<EntityId> = BTreeSet::new();
    for clip_id in &targets {
        let entry = project.clip_pool.get(clip_id).ok_or_else(|| {
            fault_json!(
                entity_not_found,
                format!("片段 {clip_id} 不存在，无法执行 {}", op.kind_name()),
                "reason": "transformClipNotFound",
                "clipId": clip_id.to_canonical_string(),
                "hint": "`clipIds` 必须列出现存 MIDI 片段 id（省略则用顶层 clipId）",
            )
        })?;
        let notes = entry.content.notes().ok_or_else(|| {
            Fault::clip_not_midi(
                clip_id.to_canonical_string(),
                format!("片段 {clip_id} 不是 MIDI 片段，无法执行 {}", op.kind_name()),
                PITCH_TRANSFORM_NEEDS_MIDI_HINT,
            )
        })?;
        available.extend(notes.keys().copied());
        clip_notes.push((*clip_id, notes));
    }
    validate_selection_note_ids(&available, selection, &targets)?;

    struct MappedNote {
        clip_id: EntityId,
        note_id: EntityId,
        original_pitch: u8,
        start_tick: u64,
        velocity: u8,
        new_pitch: u8,
    }
    let mut mapped: Vec<MappedNote> = Vec::new();
    for (clip_id, notes) in &clip_notes {
        for (note_id, note) in notes.iter() {
            if !selection.is_empty() && !selection.matches(note) {
                continue;
            }
            let new_pitch = match op {
                NoteOp::ScaleSnapClip { scale, .. } => {
                    snap_pitch_to_scale(note.pitch, root, *scale, tie)
                }
                NoteOp::ModeTransformClip {
                    from_mode, to_mode, ..
                } => map_mode_pitch(note.pitch, root, *from_mode, *to_mode, tie),
                _ => unreachable!(),
            };
            mapped.push(MappedNote {
                clip_id: *clip_id,
                note_id: *note_id,
                original_pitch: note.pitch,
                start_tick: note.start_tick,
                velocity: note.velocity,
                new_pitch,
            });
        }
    }
    let mut groups: BTreeMap<(EntityId, u8, u64), Vec<usize>> = BTreeMap::new();
    for (idx, item) in mapped.iter().enumerate() {
        groups
            .entry((item.clip_id, item.new_pitch, item.start_tick))
            .or_default()
            .push(idx);
    }
    let duplicate_groups = groups.values().filter(|group| group.len() > 1).count();
    let mut drop_indices: BTreeSet<usize> = BTreeSet::new();
    if duplicate_policy == TransformDuplicatePolicy::DropQuietest {
        for group in groups.values().filter(|group| group.len() > 1) {
            let winner = *group
                .iter()
                .max_by(|&&left, &&right| {
                    let l = &mapped[left];
                    let r = &mapped[right];
                    l.velocity
                        .cmp(&r.velocity)
                        .then_with(|| r.note_id.cmp(&l.note_id))
                })
                .expect("non-empty group");
            for &idx in group {
                if idx != winner {
                    drop_indices.insert(idx);
                }
            }
        }
    }
    let mut ops: Vec<NoteOp> = Vec::new();
    let mut changed_count = 0usize;
    let mut unchanged_count = 0usize;
    let mut deleted_count = 0usize;
    for (idx, item) in mapped.iter().enumerate() {
        if drop_indices.contains(&idx) {
            ops.push(NoteOp::Delete {
                note_id: item.note_id,
                clip_id: Some(item.clip_id),
            });
            deleted_count += 1;
            continue;
        }
        if item.new_pitch == item.original_pitch {
            unchanged_count += 1;
            continue;
        }
        let delta = i16::from(item.new_pitch) - i16::from(item.original_pitch);
        let delta_pitch = i8::try_from(delta).map_err(|_| {
            fault_json!(
                out_of_range,
                format!("音阶变换音高差 {delta} 超出 i8"),
                "noteId": item.note_id.to_canonical_string(),
            )
        })?;
        ops.push(NoteOp::Move {
            note_id: item.note_id,
            delta_tick: 0,
            delta_pitch,
            clip_id: Some(item.clip_id),
        });
        changed_count += 1;
    }
    let mut summary = serde_json::Map::new();
    summary.insert("code".to_owned(), Value::from("pitchTransformSummary"));
    summary.insert("severity".to_owned(), Value::from("info"));
    summary.insert("blocking".to_owned(), Value::from(false));
    summary.insert("transform".to_owned(), Value::from(op.kind_name()));
    if let Value::Object(extra) = kind_specific {
        for (key, value) in extra {
            summary.insert(key, value);
        }
    }
    summary.insert("tiePolicy".to_owned(), Value::from(tie.as_str()));
    summary.insert(
        "duplicatePolicy".to_owned(),
        Value::from(duplicate_policy.as_str()),
    );
    summary.insert(
        "clipIds".to_owned(),
        Value::Array(
            targets
                .iter()
                .map(|id| Value::from(id.to_canonical_string()))
                .collect(),
        ),
    );
    summary.insert("clipCount".to_owned(), Value::from(targets.len()));
    summary.insert("selectedNoteCount".to_owned(), Value::from(mapped.len()));
    summary.insert("pitchChangedCount".to_owned(), Value::from(changed_count));
    summary.insert("unchangedCount".to_owned(), Value::from(unchanged_count));
    summary.insert(
        "duplicatePitchTickCount".to_owned(),
        Value::from(duplicate_groups),
    );
    summary.insert(
        "deletedDuplicateCount".to_owned(),
        Value::from(deleted_count),
    );
    summary.insert(
        "affectedNoteCount".to_owned(),
        Value::from(changed_count + deleted_count),
    );
    summary.insert(
        "message".to_owned(),
        Value::from(format!(
            "{} 服务端完成：{} 个选区音符，{} 改音高，{} 不变，{} 组重复 (tie={}, duplicate={})",
            op.kind_name(),
            mapped.len(),
            changed_count,
            unchanged_count,
            duplicate_groups,
            tie.as_str(),
            duplicate_policy.as_str()
        )),
    );
    Ok(Some(PitchTransformPlan {
        ops,
        summary: Value::Object(summary),
    }))
}

/// Summaries for scaleSnapClip/modeTransformClip ops (used in edit_notes warnings[]).
pub fn pitch_transform_summaries(
    project: &YebanProjectV1,
    clip_id: &EntityId,
    ops: &[NoteOp],
) -> Result<Vec<Value>, Fault> {
    let mut summaries = Vec::new();
    for op in ops {
        if let Some(plan) = plan_pitch_transform(project, clip_id, op)? {
            summaries.push(plan.summary);
        }
    }
    Ok(summaries)
}

/// Filter a clip's note map according to `selection` (borrowing all notes when empty).
fn filtered_clip_notes(
    notes: &BTreeMap<EntityId, MidiNote>,
    selection: &NoteSelectionFilter,
) -> BTreeMap<EntityId, MidiNote> {
    if selection.is_empty() {
        return notes.clone();
    }
    notes
        .iter()
        .filter(|(_, note)| selection.matches(note))
        .map(|(id, note)| (*id, note.clone()))
        .collect()
}

impl NoteOp {
    /// Selection filter carried by clip-level transform ops (if any).
    #[must_use]
    pub const fn selection_filter(&self) -> Option<&NoteSelectionFilter> {
        match self {
            Self::TransposeClip { selection, .. }
            | Self::ShiftClip { selection, .. }
            | Self::QuantizeClip { selection, .. }
            | Self::InvertClip { selection, .. }
            | Self::RetrogradeClip { selection, .. }
            | Self::HumanizeClip { selection, .. }
            | Self::VelocityShapeClip { selection, .. }
            | Self::ScaleSnapClip { selection, .. }
            | Self::ModeTransformClip { selection, .. } => Some(selection),
            _ => None,
        }
    }
}

/// Attach `opIndex` to a `Fault::Domain` error payload without clobbering existing fields.
fn attach_op_index(fault: Fault, op_index: usize) -> Fault {
    match fault {
        Fault::Domain {
            code,
            message,
            mut data,
        } => {
            if !matches!(data, Some(Value::Object(_))) {
                data = Some(Value::Object(Map::new()));
            }
            if let Some(Value::Object(obj)) = data.as_mut() {
                obj.entry("opIndex".to_owned())
                    .or_insert_with(|| Value::from(op_index));
            }
            Fault::Domain {
                code,
                message,
                data,
            }
        }
        other => other,
    }
}

/// Model-simulation failure in the same shape as a compile fault: model
/// error mapped through [`from_model`] and attributed to the op being
/// simulated (`opIndex` = submitted index; multiselect expanded ops name
/// the batch field/id). Previously these failures escaped only via the
/// later proposal replay with no `opIndex` at all (ISS-MYA3O63U-C587D7).
fn sim_failure_fault(
    error: &yeban_model::ModelError,
    op_index: usize,
    origin: Option<&OpOrigin>,
) -> Fault {
    let fault = from_model("音符操作模拟", error);
    match origin {
        Some(origin) => attribute_fault(fault, origin),
        None => attach_op_index(fault, op_index),
    }
}

/// Rewrite a compile fault's attribution to the op the caller actually
/// submitted: `opIndex` is the submitted index, and a multiselect member
/// failure names the batch field, its element index/path
/// (`ops[i].placementIds[j]`) and the offending id — never the envelope
/// `clipId` (ISS-MYA1Z0LN-675E12, ISS-MYB5ZOI0-F7CCCF; previously the
/// expansion position leaked as `opIndex` and the element was unnamed).
fn attribute_fault(fault: Fault, origin: &OpOrigin) -> Fault {
    match fault {
        Fault::Domain {
            code,
            message,
            mut data,
        } => {
            if !matches!(data, Some(Value::Object(_))) {
                data = Some(Value::Object(Map::new()));
            }
            if let Some(Value::Object(obj)) = data.as_mut() {
                obj.insert("opIndex".to_owned(), Value::from(origin.source_index));
                if let Some((batch_key, batch_index, id)) = &origin.batch {
                    obj.insert("field".to_owned(), Value::from(*batch_key));
                    obj.insert(
                        "path".to_owned(),
                        Value::from(format!(
                            "ops[{}].{}[{}]",
                            origin.source_index, batch_key, batch_index
                        )),
                    );
                    obj.insert("received".to_owned(), Value::from(id.clone()));
                    obj.insert("batchField".to_owned(), Value::from(*batch_key));
                    obj.insert("batchId".to_owned(), Value::from(id.clone()));
                    obj.insert("batchIndex".to_owned(), Value::from(*batch_index));
                    let id_key = if *batch_key == "placementIds" {
                        "placementId"
                    } else {
                        "trackId"
                    };
                    obj.entry(id_key.to_owned())
                        .or_insert_with(|| Value::from(id.clone()));
                }
            }
            Fault::Domain {
                code,
                message,
                data,
            }
        }
        other => other,
    }
}

/// 整片段移调形态允许出现的**全部**键（判别键 + 半音增量 + 可选选区）。
pub const TRANSPOSE_CLIP_FIELDS: [&str; 5] = [
    "kind",
    TRANSPOSE_CLIP_DELTA_FIELD,
    SELECTION_NOTE_IDS_FIELD,
    SELECTION_START_TICK_FIELD,
    SELECTION_END_TICK_FIELD,
];

/// `ops[].kind` 的**整片段平移**形态名（T-FIX-2020313：拖拽的时间+音高
/// 双轴形态；无选区时编译成一条紧凑 `Op::ShiftClipNotes`，不逐音展开）。
pub const SHIFT_CLIP_KIND: &str = "shiftClip";

/// 整片段平移形态允许出现的**全部**键（判别键 + tick/半音增量 + 可选选区）。
pub const SHIFT_CLIP_FIELDS: [&str; 6] = [
    "kind",
    "deltaTick",
    "deltaPitch",
    SELECTION_NOTE_IDS_FIELD,
    SELECTION_START_TICK_FIELD,
    SELECTION_END_TICK_FIELD,
];

/// `ops[].kind` 的**整片段量化**形态名（与 [`TRANSPOSE_CLIP_KIND`] 同一先例：
pub const QUANTIZE_CLIP_KIND: &str = "quantizeClip";
/// `quantizeClip` 的**网格时值**字段名（必填，非零 tick）。
pub const QUANTIZE_CLIP_GRID_FIELD: &str = "gridTicks";
/// `quantizeClip` 的**强度**字段名（可选，千分比 0..=1000；缺省 = 1000 = 完全贴格）。
pub const QUANTIZE_CLIP_STRENGTH_FIELD: &str = "strengthPermille";
/// `quantizeClip` 的**摇摆**字段名（可选，千分比 0..=1000；缺省 = 0 = 直拍，
/// 奇数格线后移 `gridTicks * swingPermille / 2000`，与 GUI 量化摇摆同口径；
/// ⛔ 鼓机摇摆的 500 = 直拍）。
pub const QUANTIZE_CLIP_SWING_FIELD: &str = "swingPermille";
/// `quantizeClip` 允许出现的全部键。
pub const QUANTIZE_CLIP_FIELDS: [&str; 7] = [
    "kind",
    QUANTIZE_CLIP_GRID_FIELD,
    QUANTIZE_CLIP_STRENGTH_FIELD,
    QUANTIZE_CLIP_SWING_FIELD,
    SELECTION_NOTE_IDS_FIELD,
    SELECTION_START_TICK_FIELD,
    SELECTION_END_TICK_FIELD,
];

/// `ops[].kind` 的**整片段倒影**形态名（音高绕轴镜像：p → 2·axis − p；
pub const INVERT_CLIP_KIND: &str = "invertClip";
/// `invertClip` 的**镜像轴音高**字段名（可选，0..=127；缺省 = 片段音域中点）。
pub const INVERT_CLIP_AXIS_FIELD: &str = "axisPitch";
/// `invertClip` 允许出现的全部键。
pub const INVERT_CLIP_FIELDS: [&str; 5] = [
    "kind",
    INVERT_CLIP_AXIS_FIELD,
    SELECTION_NOTE_IDS_FIELD,
    SELECTION_START_TICK_FIELD,
    SELECTION_END_TICK_FIELD,
];

/// `ops[].kind` 的**整片段逆行**形态名（音符时序首尾翻转，时值不变；
pub const RETROGRADE_CLIP_KIND: &str = "retrogradeClip";
/// `move` 允许出现的全部键（判别键 + 音符身份 + 两个增量）；片段与音轨寻址只在工具顶层。
pub const MOVE_FIELDS: [&str; 4] = ["kind", "noteId", "deltaTick", "deltaPitch"];
/// `retrogradeClip` 允许出现的全部键（判别键 + 可选选区 + 可选跨片段批量
/// `clipIds`，T-FIX-2020597）。
pub const RETROGRADE_CLIP_FIELDS: [&str; 5] = [
    "kind",
    SELECTION_NOTE_IDS_FIELD,
    SELECTION_START_TICK_FIELD,
    SELECTION_END_TICK_FIELD,
    TRANSFORM_CLIP_IDS_FIELD,
];

/// `ops[].kind` 的**整片段人性化**形态名（确定性抖动：微时值 + 力度；
pub const HUMANIZE_CLIP_KIND: &str = "humanizeClip";
/// `humanizeClip` 的**种子**字段名（必填，u64；同一种子 = 同一份抖动）。
pub const HUMANIZE_CLIP_SEED_FIELD: &str = "seed";
/// `humanizeClip` 的**时值抖动幅度**字段名（**可选，缺省 0**，微时值 ±n tick，
pub const HUMANIZE_CLIP_TIME_FIELD: &str = "timeJitterTicks";
/// `humanizeClip` 的**力度抖动幅度**字段名（**可选，缺省 0**，±n；结果裁进 1..=127）。
pub const HUMANIZE_CLIP_VELOCITY_FIELD: &str = "velocityJitter";
/// `humanizeClip` 允许出现的全部键。
pub const HUMANIZE_CLIP_FIELDS: [&str; 14] = [
    "kind",
    HUMANIZE_CLIP_SEED_FIELD,
    HUMANIZE_CLIP_TIME_FIELD,
    HUMANIZE_CLIP_VELOCITY_FIELD,
    HUMANIZE_CLIP_MODEL_FIELD,
    HUMANIZE_CLIP_TIMING_STD_FIELD,
    HUMANIZE_CLIP_VELOCITY_STD_FIELD,
    HUMANIZE_CLIP_AR_ALPHA_FIELD,
    HUMANIZE_CLIP_HMM_STAY_FIELD,
    HUMANIZE_CLIP_HURST_FIELD,
    HUMANIZE_CLIP_FGN_WEIGHT_FIELD,
    SELECTION_NOTE_IDS_FIELD,
    SELECTION_START_TICK_FIELD,
    SELECTION_END_TICK_FIELD,
];
/// `humanizeClip` 的**抖动模型**字段名（可选，`"uniform"` / `"structured"`；
pub const HUMANIZE_CLIP_MODEL_FIELD: &str = "model";
/// `humanizeClip` 的**结构化时值高斯 σ**字段名（可选，tick；缺省 =
pub const HUMANIZE_CLIP_TIMING_STD_FIELD: &str = "timingStdTicks";
/// `humanizeClip` 的**结构化力度高斯 σ**字段名（可选；缺省 =
pub const HUMANIZE_CLIP_VELOCITY_STD_FIELD: &str = "velocityStd";
/// `humanizeClip` 的**自回归系数 α 千分比**字段名（可选，0..=950；
pub const HUMANIZE_CLIP_AR_ALPHA_FIELD: &str = "arAlphaPermille";
/// `humanizeClip` 的 **HMM 自留概率 p 千分比**字段名（可选，0..=990；
pub const HUMANIZE_CLIP_HMM_STAY_FIELD: &str = "hmmStayPermille";
/// `humanizeClip` 的 **fGn Hurst 指数 H 千分比**字段名（可选，500..=950；
pub const HUMANIZE_CLIP_HURST_FIELD: &str = "hurstPermille";
/// `humanizeClip` 的 **fGn 混合权重 w 千分比**字段名（可选，0..=1000；
pub const HUMANIZE_CLIP_FGN_WEIGHT_FIELD: &str = "fgnWeightPermille";

/// `ops[].kind` 的**整片段力度塑形**形态名（批量力度：舒适区 / 重音 / 幽灵音 +
pub const VELOCITY_SHAPE_CLIP_KIND: &str = "velocityShapeClip";
/// `velocityShapeClip` 的**种子**字段名（必填，u64；同种子 = 同一份塑形，跨工程/轨可复现）。
pub const VELOCITY_SHAPE_CLIP_SEED_FIELD: &str = "seed";
/// `velocityShapeClip` 的**舒适区下限**字段名（可选，缺省 65）。
pub const VELOCITY_SHAPE_CLIP_COMFORT_MIN_FIELD: &str = "comfortMin";
/// `velocityShapeClip` 的**舒适区上限**字段名（可选，缺省 95）。
pub const VELOCITY_SHAPE_CLIP_COMFORT_MAX_FIELD: &str = "comfortMax";
/// `velocityShapeClip` 的**重音下限**字段名（可选，缺省 101）。
pub const VELOCITY_SHAPE_CLIP_ACCENT_MIN_FIELD: &str = "accentMin";
/// `velocityShapeClip` 的**幽灵音下限**字段名（可选，缺省 35）。
pub const VELOCITY_SHAPE_CLIP_GHOST_MIN_FIELD: &str = "ghostMin";
/// `velocityShapeClip` 的**幽灵音上限**字段名（可选，缺省 50）。
pub const VELOCITY_SHAPE_CLIP_GHOST_MAX_FIELD: &str = "ghostMax";
/// `velocityShapeClip` 的**施加强度**字段名（可选，千分比 0..=1000；缺省 = 1000）。
pub const VELOCITY_SHAPE_CLIP_STRENGTH_FIELD: &str = "strengthPermille";
/// `velocityShapeClip` 的**带内抖动幅度**字段名（可选，±n；缺省 = 3）。
pub const VELOCITY_SHAPE_CLIP_JITTER_FIELD: &str = "jitter";
/// `velocityShapeClip` 允许出现的全部键。
pub const VELOCITY_SHAPE_CLIP_FIELDS: [&str; 12] = [
    "kind",
    VELOCITY_SHAPE_CLIP_SEED_FIELD,
    VELOCITY_SHAPE_CLIP_COMFORT_MIN_FIELD,
    VELOCITY_SHAPE_CLIP_COMFORT_MAX_FIELD,
    VELOCITY_SHAPE_CLIP_ACCENT_MIN_FIELD,
    VELOCITY_SHAPE_CLIP_GHOST_MIN_FIELD,
    VELOCITY_SHAPE_CLIP_GHOST_MAX_FIELD,
    VELOCITY_SHAPE_CLIP_STRENGTH_FIELD,
    VELOCITY_SHAPE_CLIP_JITTER_FIELD,
    SELECTION_NOTE_IDS_FIELD,
    SELECTION_START_TICK_FIELD,
    SELECTION_END_TICK_FIELD,
];

/// `ops[].kind` 的**和弦**形态名（一次写一个和弦：同组音符共享起点，
pub const ADD_CHORD_KIND: &str = "addChord";
/// `ops[].kind` 的**批量音符**形态名（一次写一批音符：各音起点独立，
pub const ADD_NOTES_KIND: &str = "addNotes";
/// `addChord` / `addNotes` 的**音符数组**字段名（必填；每个元素都是
pub const ADD_CHORD_NOTES_FIELD: &str = "notes";
/// `addNotes` 的**音符数组**字段名（与 [`ADD_CHORD_NOTES_FIELD`] 同词：
pub const ADD_NOTES_NOTES_FIELD: &str = ADD_CHORD_NOTES_FIELD;
/// `addChord` 允许出现的全部键。
pub const ADD_CHORD_FIELDS: [&str; 2] = ["kind", ADD_CHORD_NOTES_FIELD];
/// `addNotes` 允许出现的全部键。
pub const ADD_NOTES_FIELDS: [&str; 2] = ["kind", ADD_NOTES_NOTES_FIELD];

/// `ops[].kind` 的**整片段和弦错开**形态名（同 `start_tick` 的和弦组内各音按
pub const CHORD_STAGGER_CLIP_KIND: &str = "chordStaggerClip";
/// `chordStaggerClip` 的**种子**字段名（必填，u64；同种子 = 同一份错开，跨工程/轨可复现）。
pub const CHORD_STAGGER_CLIP_SEED_FIELD: &str = "seed";
/// `chordStaggerClip` 的**每步标称错开量**字段名（必填，tick，1..=240）。
pub const CHORD_STAGGER_CLIP_STAGGER_FIELD: &str = "staggerTicks";
/// `chordStaggerClip` 的**错开方向**字段名（可选，`"up"` / `"down"`；缺省 `"up"`）。
pub const CHORD_STAGGER_CLIP_DIRECTION_FIELD: &str = "direction";
/// `chordStaggerClip` 的**每音附加抖动幅度**字段名（可选，±n tick；缺省 = 0）。
pub const CHORD_STAGGER_CLIP_JITTER_FIELD: &str = "jitterTicks";
/// `chordStaggerClip` 允许出现的全部键。
pub const CHORD_STAGGER_CLIP_FIELDS: [&str; 5] = [
    "kind",
    CHORD_STAGGER_CLIP_SEED_FIELD,
    CHORD_STAGGER_CLIP_STAGGER_FIELD,
    CHORD_STAGGER_CLIP_DIRECTION_FIELD,
    CHORD_STAGGER_CLIP_JITTER_FIELD,
];

/// `ops[].kind` 的**整片段复制**形态名（克隆池条目；可选地同时摆上新片段，
pub const DUPLICATE_CLIP_KIND: &str = "duplicateClip";
/// `duplicateClip` 的**新片段身份**字段名（可选；缺省 = 由源身份派生的确定性身份）。
pub const DUPLICATE_CLIP_NEW_ID_FIELD: &str = "newClipId";
/// `duplicateClip` 的**新片段显示名**字段名（可选；缺省 = 源名 + " copy"）。
pub const DUPLICATE_CLIP_NAME_FIELD: &str = "name";
/// `duplicateClip` 的**目标音轨**字段名（可选；与 `startTick` 同给才摆放）。
pub const DUPLICATE_CLIP_TRACK_FIELD: &str = "trackId";
/// `duplicateClip` 的**摆放起点**字段名（可选；与 `trackId` 同给才摆放）。
pub const DUPLICATE_CLIP_START_FIELD: &str = "startTick";
/// `duplicateClip` 的**摆放时值**字段名（可选；缺省 = 源片段的音符跨度）。
pub const DUPLICATE_CLIP_DURATION_FIELD: &str = "durationTicks";
/// `duplicateClip` 的**源片段**字段名（可选；给则本条自带源寻址，不读顶层
/// `clipId`，同批可复制不同源片段；省略 = 顶层 `clipId`/`clipName`）。
pub const DUPLICATE_CLIP_SOURCE_FIELD: &str = "clipId";
/// `duplicateClip` 允许出现的全部键。
pub const DUPLICATE_CLIP_FIELDS: [&str; 7] = [
    "kind",
    DUPLICATE_CLIP_SOURCE_FIELD,
    DUPLICATE_CLIP_NEW_ID_FIELD,
    DUPLICATE_CLIP_NAME_FIELD,
    DUPLICATE_CLIP_TRACK_FIELD,
    DUPLICATE_CLIP_START_FIELD,
    DUPLICATE_CLIP_DURATION_FIELD,
];

/// `ops[].kind` 的**整轨复制**形态名（与 GUI `track-duplicate` 同语义：
/// 深拷贝片段池条目/摆放/设备链/自动化/宏/出边，全部换新身份）。
pub const DUPLICATE_TRACK_KIND: &str = "duplicateTrack";
/// `duplicateTrack` 的**源音轨**字段名（必填）。
pub const DUPLICATE_TRACK_SOURCE_FIELD: &str = "trackId";
/// `duplicateTrack` 的**新音轨身份**字段名（可选；缺省 = 由源身份+新名决定论派生）。
pub const DUPLICATE_TRACK_NEW_ID_FIELD: &str = "newTrackId";
/// `duplicateTrack` 的**新音轨显示名**字段名（可选；缺省 = "{源名} copy"，重名自动加序号）。
pub const DUPLICATE_TRACK_NAME_FIELD: &str = "name";
/// `duplicateTrack` 允许出现的全部键。
pub const DUPLICATE_TRACK_FIELDS: [&str; 4] = [
    "kind",
    DUPLICATE_TRACK_SOURCE_FIELD,
    DUPLICATE_TRACK_NEW_ID_FIELD,
    DUPLICATE_TRACK_NAME_FIELD,
];

/// `ops[].kind` 的**新增音轨**形态名（写 [`Op::AddTrack`]）。
pub const ADD_TRACK_KIND: &str = "addTrack";

/// 新增音轨形态的目标字段名（`ops[].trackId`，**可选**）。
pub const ADD_TRACK_TRACK_FIELD: &str = "trackId";

/// 新增音轨形态的**显示名**字段名（`ops[].name`，必填，非空字符串）。
pub const ADD_TRACK_NAME_FIELD: &str = "name";

/// 新增音轨形态的**音轨类型**字段名（`ops[].trackKind`，必填，规范枚举串）。
pub const ADD_TRACK_KIND_FIELD: &str = "trackKind";

/// 新增音轨形态允许出现的**全部**键（判别键 + 两个必填字段 + 可选 `trackId`）。
pub const ADD_TRACK_FIELDS: [&str; 4] = [
    "kind",
    ADD_TRACK_TRACK_FIELD,
    ADD_TRACK_NAME_FIELD,
    ADD_TRACK_KIND_FIELD,
];

/// `ops[].kind` 的**新建路由节点**形态名（写 [`Op::AddRoutingNode`]）。
pub const ADD_ROUTING_NODE_KIND: &str = "addRoutingNode";

/// 新建路由节点形态允许出现的**全部**键（判别键 + 寻址键）。
pub const ADD_ROUTING_NODE_FIELDS: [&str; 2] = ["kind", ROUTING_NODE_FIELD];

/// `ops[].kind` 的**建立路由边**形态名（写 [`Op::ConnectRouting`]）。
pub const CONNECT_ROUTING_KIND: &str = "connectRouting";

/// 建立路由边形态的**边身份**字段名（`ops[].edgeId`，必填）。
pub const CONNECT_EDGE_FIELD: &str = ROUTING_EDGE_FIELD;

/// 建立路由边形态的**源节点**字段名（`ops[].sourceNode`，必填）。
pub const CONNECT_SOURCE_FIELD: &str = "sourceNode";

/// 建立路由边形态的**目标节点**字段名（`ops[].destinationNode`，必填）。
pub const CONNECT_DESTINATION_FIELD: &str = "destinationNode";

/// 建立路由边形态的**路由类型**字段名（`ops[].edgeKind`，必填，规范枚举串）。
pub const CONNECT_EDGE_KIND_FIELD: &str = "edgeKind";

/// 建立路由边形态的**增益**字段名（`ops[].gainDb`，**可选**）。
pub const CONNECT_GAIN_FIELD: &str = "gainDb";

/// 建立路由边形态允许出现的**全部**键（判别键 + 四个必填 + 一个可选）。
pub const CONNECT_ROUTING_FIELDS: [&str; 6] = [
    "kind",
    CONNECT_EDGE_FIELD,
    CONNECT_SOURCE_FIELD,
    CONNECT_DESTINATION_FIELD,
    CONNECT_EDGE_KIND_FIELD,
    CONNECT_GAIN_FIELD,
];

/// `ops[].kind` 的**取走路由节点**形态名（写 [`Op::RemoveRoutingNode`]）。
pub const REMOVE_ROUTING_NODE_KIND: &str = "removeRoutingNode";

/// 取走路由节点形态允许出现的**全部**键（判别键 + 寻址键）。
pub const REMOVE_ROUTING_NODE_FIELDS: [&str; 2] = ["kind", ROUTING_NODE_FIELD];

/// `ops[].kind` 的**取走曲式段落**形态名（写 [`Op::RemoveSection`]）。
pub const REMOVE_SECTION_KIND: &str = "removeSection";

/// 取走段落形态的**目标**字段名（`ops[].sectionId`，必填）。
pub const SECTION_FIELD: &str = "sectionId";

/// 取走段落形态的**按名寻址**字段名（`ops[].sectionName`，与 [`SECTION_FIELD`] 二选一）。
pub const SECTION_NAME_REF_FIELD: &str = "sectionName";

/// 取走段落形态允许出现的**全部**键（判别键 + 寻址键）。
pub const REMOVE_SECTION_FIELDS: [&str; 3] = ["kind", SECTION_FIELD, SECTION_NAME_REF_FIELD];

/// `ops[].kind` 的**取走场景**形态名（写 [`Op::RemoveScene`]）。
pub const REMOVE_SCENE_KIND: &str = "removeScene";

/// 取走场景形态的**目标**字段名（`ops[].sceneId`，必填）。
pub const SCENE_FIELD: &str = "sceneId";

/// 取走场景形态允许出现的**全部**键（判别键 + 寻址键）。
pub const REMOVE_SCENE_FIELDS: [&str; 2] = ["kind", SCENE_FIELD];

/// `ops[].kind` 的**写入场景**形态名（写 [`Op::SetScene`]）。
pub const SET_SECTION_KIND: &str = "setSection";

/// `setSection` 的**自包含载荷**字段名（`ops[].section`，必填对象）。
pub const SECTION_PAYLOAD_FIELD: &str = "section";

/// `setSection` 载荷里的**新建**判别键（`section.create`，可选布尔，缺省 = 更新）。
pub const SECTION_CREATE_FIELD: &str = "create";

/// `setSection` 载荷里的**段落名**（`section.name`，非空字符串）。
pub const SECTION_NAME_FIELD: &str = "name";

/// `setSection` 载荷里的**起始 tick**（`section.startTick`，非负整数）。
pub const SECTION_START_FIELD: &str = "startTick";

/// `setSection` 载荷里的**结束 tick**（`section.endTick`，非负整数）。
pub const SECTION_END_FIELD: &str = "endTick";

/// `setSection` 载荷里的**界面色标**（`section.color`，缺省 = 保留；字符串 = 覆盖；`null` = 清空）。
pub const SECTION_COLOR_FIELD: &str = "color";

/// `setSection` 载荷允许出现的**全部**键（新建判别 + 四个属性）。
pub const SET_SECTION_FIELDS: [&str; 6] = [
    SECTION_CREATE_FIELD,
    SECTION_FIELD,
    SECTION_START_FIELD,
    SECTION_END_FIELD,
    SECTION_NAME_FIELD,
    SECTION_COLOR_FIELD,
];

/// `setSection` 操作对象顶层允许的**全部**键（判别键 + 载荷键）。
pub const SET_SECTION_OP_FIELDS: [&str; 2] = ["kind", SECTION_PAYLOAD_FIELD];

/// `ops[].kind` 的**时间插入/波纹移位**形态名（写一组 `MoveClipPlacement` /
/// `SetSection` / `SetAutomationPoint`，由一次 `Op::Batch` 提交）。
pub const INSERT_TIME_KIND: &str = "insertTime";

/// 波纹起点字段名（`ops[].atTick`，必填，非负整数）。
pub const INSERT_TIME_AT_TICK_FIELD: &str = "atTick";

/// 波纹位移字段名（`ops[].deltaTicks`，必填，有符号整数，不能为 0）。
pub const INSERT_TIME_DELTA_TICKS_FIELD: &str = "deltaTicks";

/// `insertTime` 允许出现的**全部**键。
pub const INSERT_TIME_FIELDS: [&str; 3] = [
    "kind",
    INSERT_TIME_AT_TICK_FIELD,
    INSERT_TIME_DELTA_TICKS_FIELD,
];

/// `ops[].kind` 的**设置场景**形态名（写 [`Op::SetScene`]）。
pub const SET_SCENE_KIND: &str = "setScene";

/// 写入场景形态的**载荷**字段名（`ops[].scene`，必填，对象）。
pub const SCENE_PAYLOAD_FIELD: &str = "scene";

/// 写入场景形态的**新建**开关字段名（`ops[].scene.create`，可选，缺省 `false`）。
pub const SCENE_CREATE_FIELD: &str = "create";

/// 写入场景形态的**场景名**字段名（`ops[].scene.name`）。
pub const SCENE_NAME_FIELD: &str = "name";

/// 写入场景形态的**速度覆盖**字段名（`ops[].scene.tempo`，可选）。
pub const SCENE_TEMPO_FIELD: &str = "tempo";

/// 写入场景形态的**界面色标**字段名（`ops[].scene.color`，可选）。
pub const SCENE_COLOR_FIELD: &str = "color";

/// 写入场景形态的 `scene` 对象允许出现的**全部**键（判别键 + 寻址键 + 三个属性键）。
pub const SET_SCENE_FIELDS: [&str; 5] = [
    SCENE_CREATE_FIELD,
    SCENE_FIELD,
    SCENE_NAME_FIELD,
    SCENE_TEMPO_FIELD,
    SCENE_COLOR_FIELD,
];

/// 写入场景形态的**操作对象**允许出现的全部键（判别键 + 载荷键）。
pub const SET_SCENE_OP_FIELDS: [&str; 2] = ["kind", SCENE_PAYLOAD_FIELD];

/// `ops[].kind` 的**取走音轨**形态名（写 [`Op::RemoveTrack`]）。
pub const REMOVE_TRACK_KIND: &str = "removeTrack";

/// 取走音轨形态的**目标**字段名（`ops[].trackId`，必填）。
pub const REMOVE_TRACK_FIELD: &str = "trackId";

/// 取走音轨形态允许出现的**全部**键（判别键 + 寻址键）。
pub const REMOVE_TRACK_FIELDS: [&str; 2] = ["kind", REMOVE_TRACK_FIELD];

/// `ops[].kind` 的**插入设备**形态名（写 [`Op::InsertDevice`]）。
pub const INSERT_DEVICE_KIND: &str = "insertDevice";

/// `ops[].kind` 的**取走设备**形态名（写 [`Op::RemoveDevice`]）。
pub const REMOVE_DEVICE_KIND: &str = "removeDevice";

/// `ops[].kind` 的**移动设备**形态名（写 [`Op::MoveDevice`]）。
pub const MOVE_DEVICE_KIND: &str = "moveDevice";

/// 设备形态的**目标音轨**字段名（`ops[].trackId`，可选）。
pub const DEVICE_TRACK_FIELD: &str = "trackId";

/// 插入设备形态的**插槽下标**字段名（`ops[].slotIndex`，可选）。
pub const DEVICE_SLOT_FIELD: &str = "slotIndex";

/// 插入设备形态的**设备载荷**字段名（`ops[].device`，必填对象）。
pub const DEVICE_PAYLOAD_FIELD: &str = "device";

/// 取走设备形态的**目标设备身份**字段名（`ops[].deviceId`，必填）。
pub const DEVICE_ID_FIELD: &str = "deviceId";

/// 插入设备形态允许出现的**全部**键（判别键 + 寻址键 + 载荷键 + 可选的槽位键）。
pub const INSERT_DEVICE_FIELDS: [&str; 4] = [
    "kind",
    DEVICE_TRACK_FIELD,
    DEVICE_PAYLOAD_FIELD,
    DEVICE_SLOT_FIELD,
];

/// 取走设备形态允许出现的**全部**键（判别键 + 寻址键）。
pub const REMOVE_DEVICE_FIELDS: [&str; 3] = ["kind", DEVICE_TRACK_FIELD, DEVICE_ID_FIELD];

/// 移动设备形态允许出现的全部键：判别键 + 寻址键 + 移动前/后槽位键。
pub const MOVE_DEVICE_FIELDS: [&str; 4] = ["kind", DEVICE_TRACK_FIELD, "fromSlot", "toSlot"];

/// `device` 载荷对象允许出现的**全部**键（camelCase，与本 crate 的工具体一致）。
pub const DEVICE_FIELDS: [&str; 6] = [
    DEVICE_ID_FIELD,
    "name",
    "kind",
    "bypassed",
    "latencySamples",
    "params",
];

/// `device.params[]` 每个元素允许出现的**全部**键。
pub const DEVICE_PARAM_FIELDS: [&str; 3] = ["name", "value", "unit"];

/// [`DeviceKind`] 在 `device.kind` 位置接受的**全部**字面量。
pub const DEVICE_KINDS: [&str; 4] = [
    "InternalInstrument",
    "InternalEffect",
    "ExternalInstrument",
    "ExternalEffect",
];

/// `insertDevice` 单台设备 `device.params[]` 的条数上限
/// （ISS-MYA0TR9C-140570）：无上限时 3000 个未知参数会被逐条存储并
/// 逐条告警，回执膨胀到近 1MB。合法设备参数远低于此（效果器整组
/// 补齐与乐器消费名都在百量级内），超限整批响亮拒绝、不做部分施加。
pub const MAX_DEVICE_PARAMS: usize = 512;

/// `device.params[].unit` 未识别参数名的单位标签长度上限（ISS-MY9SGEVT-AAE0F6）。
const MAX_DEVICE_PARAM_UNIT_CHARS: usize = 32;

/// [`TrackKind`] 在任何 `kind` 位置接受的**全部**字面量。
pub const TRACK_KINDS: [&str; 4] = ["Midi", "Audio", "AuxReturn", "Master"];

/// 泳道目标在**解析期**的形态：变体 + 额外分量（**不含**音轨身份）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneTargetSpec {
    /// 目标变体。
    pub kind: LaneKind,
    /// `SendGain` 的路由边身份。
    pub edge_id: Option<EntityId>,
    /// `DeviceParam` 的设备链下标（其余变体不用，恒 0）。
    pub slot_index: usize,
    /// `DeviceParam` 的参数下标（其余变体不用，恒 0）。
    pub param_index: usize,
    /// `Macro` 的宏下标（其余变体不用，恒 0）。
    pub macro_index: usize,
    /// `MidiCc` 的控制器号（其余变体不用，恒 0）。
    pub controller: u8,
    /// `MidiCc` 的 MIDI 通道（可选，`0..=15`；`None` = 沿用本轨通道）。
    pub channel: Option<u8>,
}

impl LaneTargetSpec {
    /// 解析 `lane` 对象里的**寻址**部分（属性键由 [`parse_lane_patch`] 读）。
    fn parse(lane: &Map<String, Value>) -> Result<Self, Fault> {
        let raw = lane
            .get(SET_AUTOMATION_LANE_FIELD)
            .ok_or_else(|| missing(SET_AUTOMATION_LANE_FIELD, "字符串"))?;
        let text = raw.as_str().ok_or_else(|| {
            fault_json!(invalid_param, format!("`{SET_AUTOMATION_LANE_FIELD}` 必须是字符串, 实际收到 {raw}"), "field": SET_AUTOMATION_LANE_FIELD,
                    "reason": "laneMustBeString",
                    "allowed": super::extension_pure::LANE_NAMES,)
        })?;
        let kind = some_or_return!(
            LaneKind::parse(text),
            Err(
                fault_json!(invalid_param, format!("未知自动化目标 `{text}`"), "field": SET_AUTOMATION_LANE_FIELD,
                    "reason": "unknownLaneTarget",
                    "received": text,
                    "allowed": super::extension_pure::LANE_NAMES,
                    "note": "只接受 project.json 里的规范变体名 (不接受 trackVolume 这类别名)",)
            )
        );
        super::automation::reject_inapplicable_lane_fields(kind, lane.keys().map(String::as_str))?;
        let edge_id = if kind.needs_edge_id() {
            let value = lane.get("edgeId").ok_or_else(|| {
                fault_json!(invalid_param, "`SendGain` 目标必须给定 `edgeId` (路由边身份)", "field": "edgeId", "reason": "edgeIdRequired")
            })?;
            let text = value.as_str().ok_or_else(|| {
                Fault::invalid_param_msg(format!("`edgeId` 必须是字符串, 实际收到 {value}"))
            })?;
            Some(EntityId::from_str(text).map_err(|error| {
                Fault::invalid_param_msg(format!("`edgeId` 不是合法 ULID: {error}"))
            })?)
        } else {
            None
        };
        let slot_index = if kind.needs_device_slot() {
            read_usize(lane, "slotIndex")?
        } else {
            0
        };
        let param_index = if kind.needs_device_slot() {
            read_usize(lane, "paramIndex")?
        } else {
            0
        };
        let macro_index = if kind.needs_macro_index() {
            read_usize(lane, "macroIndex")?
        } else {
            0
        };
        let controller = if kind.needs_controller() {
            let raw = read_usize(lane, "controller")?;
            if raw > usize::from(u8::MAX) {
                return Err(
                    fault_json!(invalid_param, format!("`controller` 超出 u8 表示范围: {raw}"), "field": "controller", "value": raw),
                );
            }
            u8::try_from(raw).unwrap_or(u8::MAX)
        } else {
            0
        };
        // `channel` 可选：给了就必须在 0..=15，越界点名拒绝，不静默忽略。
        let channel = if lane.contains_key("channel") {
            let raw = read_usize(lane, "channel")?;
            if raw > 15 {
                return Err(fault_json!(invalid_param,
                    format!("`channel` 超出 MIDI 通道范围 0..=15: {raw}"),
                    "field": "channel", "reason": "invalidMidiChannel", "value": raw,
                    "hint": "MIDI 通道只取 0..=15；缺省（不给 channel）沿用本轨通道"));
            }
            Some(u8::try_from(raw).unwrap_or(u8::MAX))
        } else {
            None
        };
        Ok(Self {
            kind,
            edge_id,
            slot_index,
            param_index,
            macro_index,
            controller,
            channel,
        })
    }

    /// 落到具体音轨身份上，构造模型的 [`AutomationTarget`]。
    #[must_use]
    pub fn target(self, track_id: EntityId) -> AutomationTarget {
        match self.kind {
            LaneKind::TrackVolume => AutomationTarget::TrackVolume { track_id },
            LaneKind::TrackPan => AutomationTarget::TrackPan { track_id },
            LaneKind::SendGain => AutomationTarget::SendGain {
                track_id,
                edge_id: self
                    .edge_id
                    .expect("`SendGain` 的 `edgeId` 由 `parse` 强制存在"),
            },
            LaneKind::DeviceParam => AutomationTarget::DeviceParam {
                track_id,
                slot_index: self.slot_index,
                param_index: self.param_index,
            },
            LaneKind::Macro => AutomationTarget::Macro {
                track_id,
                macro_index: self.macro_index,
            },
            LaneKind::MidiCc => AutomationTarget::MidiCc {
                track_id,
                controller: self.controller,
                channel: self.channel,
            },
        }
    }
}

/// 一个自动化点的**寻址**（`ops[].point` 的寻址那一半，恰好二选一）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointAddress {
    /// 按 `tick` 寻址：**文档里恰好一个**落在该 tick 上的点
    Tick(u64),
    /// 按**显式身份**寻址（点不存在 → `ENTITY_NOT_FOUND`）。
    Id(EntityId),
}

/// 一次 `setAutomationLane` 的编译结果（目标的分量 + **替换后**的整条泳道，或"取走"）。
#[derive(Clone, Debug, PartialEq)]
pub struct LaneEdit {
    /// 目标的分量（音轨身份由 [`compile`] 补上）。
    pub spec: LaneTargetSpec,
    /// 调用方给出的**属性覆盖**（`None` = 该键缺省 = 保留现值）。
    pub change: LaneChange,
}

/// `setAutomationLane` 真正要改的东西。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LaneChange {
    /// 把泳道替换成给定的属性组合（未给的键保留文档现值）。
    Set(LanePatch),
    /// 把泳道从文档里取走（[`Op::RemoveAutomationLane`]）。
    Remove,
}

/// 泳道属性的**逐键覆盖**（`None` = 调用方没提这个键 ⇒ 保留现值）。
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct LanePatch {
    /// 读开关。
    pub read_enabled: Option<bool>,
    /// 写模式。
    pub write_mode: Option<AutomationWriteMode>,
    /// 取值域覆盖（外层 `Option` = 调用方提没提；内层 = 覆盖值还是"清掉"）。
    pub domain: Option<Option<AutomationValueDomain>>,
}

impl LanePatch {
    /// 该覆盖是否一个键都没提（`true` ⇒ 替换结果必然等于文档现值，是一次无操作）。
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.read_enabled.is_none() && self.write_mode.is_none() && self.domain.is_none()
    }

    /// 把覆盖施加到一条**基础**泳道上（基础 = 文档现值，或没有泳道时的隐式默认）。
    #[must_use]
    pub fn apply_to(self, base: &AutomationLane) -> AutomationLane {
        let mut lane = base.clone();
        if let Some(read_enabled) = self.read_enabled {
            lane.read_enabled = read_enabled;
        }
        if let Some(write_mode) = self.write_mode {
            lane.write_mode = write_mode;
        }
        if let Some(domain) = self.domain {
            lane.domain = domain;
        }
        lane
    }
}

/// 一个场景的**逐键覆盖**（`None` = 调用方没提这个键 ⇒ 保留现值）。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ScenePatch {
    /// 场景名（`None` = 保留现值）。
    pub name: Option<String>,
    /// 速度覆盖（外层 `Option` = 调用方提没提；内层 = 覆盖值还是"清掉"）。
    pub tempo: Option<Option<f64>>,
    /// 界面色标（外层 `Option` = 调用方提没提；内层 = 覆盖值还是"清掉"）。
    pub color: Option<Option<String>>,
}

impl ScenePatch {
    /// 该覆盖是否一个键都没提（`true` ⇒ 结果必然等于基础，是一次无操作）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.name.is_none() && self.tempo.is_none() && self.color.is_none()
    }

    /// 把覆盖施加到一条**基础**场景上（基础 = 文档现值，或新建时的空形状）。
    #[must_use]
    pub fn apply_to(&self, base: &SceneV3) -> SceneV3 {
        let mut scene = base.clone();
        if let Some(name) = &self.name {
            scene.name.clone_from(name);
        }
        if let Some(tempo) = self.tempo {
            scene.tempo = tempo;
        }
        if let Some(color) = &self.color {
            scene.color.clone_from(color);
        }
        scene
    }
}

/// 一个段落的**逐键覆盖**（`None` = 调用方没提这个键 ⇒ 保留现值）。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SectionPatch {
    /// 段落名（`None` = 保留现值）。
    pub name: Option<String>,
    /// 起始 tick（外层 `Option` = 调用方提没提；内层恒为 `Some` ⇒ 非空字段）。
    pub start_tick: Option<u64>,
    /// 结束 tick（同上）。
    pub end_tick: Option<u64>,
    /// 界面色标（外层 `Option` = 调用方提没提；内层 = 覆盖值还是"清掉"）。
    pub color: Option<Option<String>>,
}

impl SectionPatch {
    /// 该覆盖是否一个键都没提（`true` ⇒ 结果必然等于基础，是一次无操作）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.start_tick.is_none()
            && self.end_tick.is_none()
            && self.color.is_none()
    }

    /// 把覆盖施加到一条**基础**段落上（基础 = 文档现值，或新建时的空形状）。
    #[must_use]
    pub fn apply_to(&self, base: &SectionV3) -> SectionV3 {
        let mut section = base.clone();
        if let Some(name) = &self.name {
            section.name.clone_from(name);
        }
        if let Some(start) = self.start_tick {
            section.start_tick = start;
        }
        if let Some(end) = self.end_tick {
            section.end_tick = end;
        }
        if let Some(color) = &self.color {
            section.color.clone_from(color);
        }
        section
    }
}

/// 一个音符编辑操作。
#[derive(Clone, Debug, PartialEq)]
pub enum NoteOp {
    /// 插入音符。
    Add {
        /// 完整音符。
        note: Box<MidiNote>,
    },
    /// **一次插入一个和弦**（T-FIX-831：批量加音原语）。
    AddChord {
        /// 同组音符（起点必须相同，见上）。
        notes: Vec<MidiNote>,
    },
    /// **一次插入一批音符**（T-FIX-831：批量加音原语）。
    AddNotes {
        /// 本批音符（起点各自独立）。
        notes: Vec<MidiNote>,
    },
    /// 删除音符。
    Delete {
        /// 音符身份。
        note_id: EntityId,
        /// ⭐ 第五份报告 B-4：操作自带的目标片段（可选）。
        clip_id: Option<EntityId>,
    },
    /// 平移音符。
    Move {
        /// 音符身份。
        note_id: EntityId,
        /// tick 增量。
        delta_tick: i64,
        /// 半音增量。
        delta_pitch: i8,
        /// Internal target clip override (used by cross-clip scale/mode transforms);
        /// external `move` ops leave this `None` and use the envelope `clipId`.
        clip_id: Option<EntityId>,
    },
    /// **整片段移调**（[`ADR-0034`]）：把**顶层 `clipId` 那条 MIDI 片段里的每一个音符**
    TransposeClip {
        /// 半音增量（`i8` 全值域；幅度上界就是类型本身，⛔ 另设常量）。
        delta_pitch: i8,
        /// Optional selection filter (empty = whole clip).
        selection: NoteSelectionFilter,
    },
    /// **整片段平移**（T-FIX-2020313）：顶层 `clipId` 片段全部音符
    /// （或选区内音符）同量平移 tick + 半音，拖拽手势的双轴形态。
    ShiftClip {
        /// tick 增量（可为负）。
        delta_tick: i64,
        /// 半音增量（可为负）。
        delta_pitch: i8,
        /// Optional selection filter (empty = whole clip).
        selection: NoteSelectionFilter,
    },
    /// **音阶吸附**：把选区音符吸到 `root` + `scale` 的最近调内音（等距按 `tie_policy`）。
    ScaleSnapClip {
        /// 主音音级 0..=11（C=0）。
        root_pitch_class: u8,
        /// 目标音阶/调式。
        scale: ScaleKind,
        /// 等距 tie 方向。
        tie_policy: SnapTiePolicy,
        /// 重复 `(tick, pitch)` 处理策略。
        duplicate_policy: TransformDuplicatePolicy,
        /// 可选选区（noteIds / startTick / endTick）。
        selection: NoteSelectionFilter,
        /// 可选跨片段批量；`None` = 顶层 `clipId`。
        clip_ids: Option<Vec<EntityId>>,
    },
    /// **调式变换**：将 `from_mode` 音阶的同度数音映射到 `to_mode`（同主音 `root`）。
    ModeTransformClip {
        /// 主音音级 0..=11（C=0）。
        root_pitch_class: u8,
        /// 源调式。
        from_mode: ScaleKind,
        /// 目标调式（音数与 `from_mode` 相同）。
        to_mode: ScaleKind,
        /// 非调内音先归位时的 tie 方向。
        tie_policy: SnapTiePolicy,
        /// 重复 `(tick, pitch)` 处理策略。
        duplicate_policy: TransformDuplicatePolicy,
        /// 可选选区（noteIds / startTick / endTick）。
        selection: NoteSelectionFilter,
        /// 可选跨片段批量；`None` = 顶层 `clipId`。
        clip_ids: Option<Vec<EntityId>>,
    },
    /// **整片段量化**：把顶层 `clipId` 片段里每个音符的起点吸到最近的
    QuantizeClip {
        /// 网格时值（tick，非零）。
        grid_ticks: u64,
        /// 量化强度千分比 `0..=1000`（`1000` = 完全贴格）。
        strength_permille: u16,
        /// 摇摆千分比 `0..=1000`（`0` = 直拍；奇数格线后移
        /// `grid_ticks * swing_permille / 2000`）。
        swing_permille: u16,
        /// Optional selection filter (empty = whole clip).
        selection: NoteSelectionFilter,
    },
    /// **整片段倒影**：每个音符的音高绕轴镜像（`p → 2·axis − p`）。
    InvertClip {
        /// 镜像轴音高 `0..=127`；`None` = 片段音域中点（min+max)/2。
        axis_pitch: Option<u8>,
        /// Optional selection filter (empty = whole clip).
        selection: NoteSelectionFilter,
    },
    /// **整片段逆行**：音符起点在 [minStart, maxEnd] 区间内首尾镜像
    RetrogradeClip {
        /// Optional selection filter (empty = whole clip; applied per clip).
        selection: NoteSelectionFilter,
        /// 可选跨片段批量目标（T-FIX-2020597）；`None` = 顶层 `clipId`。
        /// 给了时顶层 `clipId` 不再必需，一次调用原子逆行全部目标片段。
        clip_ids: Option<Vec<EntityId>>,
    },
    /// Split a single MIDI note at `split_tick` (lyrics stay on left half; bends partition).
    SplitNote {
        /// Target note ID.
        note_id: EntityId,
        /// Absolute split tick (must be strictly inside the note).
        split_tick: u64,
    },
    /// Merge 2+ same-pitch MIDI notes in the top-level clip into one note.
    MergeNotes {
        /// Distinct note IDs to merge.
        note_ids: Vec<EntityId>,
    },
    /// **整片段人性化**：对每个音符施加**确定性**微时值与力度抖动
    HumanizeClip {
        /// 抖动种子（同（种子，轨）⇒ 同一份抖动）。
        seed: u64,
        /// 微时值抖动幅度（tick，±n；结果裁进 ±240）。
        time_jitter_ticks: u64,
        /// 力度抖动幅度（±n；结果裁进 1..=127）。
        velocity_jitter: u8,
        /// 抖动模型（缺省 `Uniform` = 旧均匀行为）。
        model: HumanizeModel,
        /// 结构化时值高斯 σ（tick；`None` = 幅度 / 3，最小 1；
        timing_std_ticks: Option<u64>,
        /// 结构化力度高斯 σ（`None` = 幅度 / 3，最小 1；
        velocity_std: Option<u64>,
        /// 自回归系数 α 千分比（0..=950；`None` = 800；
        ar_alpha_permille: Option<u16>,
        /// HMM 自留概率 p 千分比（0..=990；`None` = 800；
        hmm_stay_permille: Option<u16>,
        /// fGn Hurst 指数 H 千分比（500..=950；`None` = 810；
        hurst_permille: Option<u16>,
        /// fGn 混合权重 w 千分比（0..=1000；`None` = 500，0 = 关掉第四层；
        fgn_weight_permille: Option<u16>,
        /// Optional selection filter (empty = whole clip).
        selection: NoteSelectionFilter,
    },
    /// **整片段力度塑形**（ROI #2：批量力度 + 和弦声部加权）：
    VelocityShapeClip {
        /// 塑形种子（同（种子，轨）⇒ 同一份塑形）。
        seed: u64,
        /// 舒适区下限（缺省 65）。
        comfort_min: u8,
        /// 舒适区上限（缺省 95）。
        comfort_max: u8,
        /// 重音下限（缺省 101）。
        accent_min: u8,
        /// 幽灵音下限（缺省 35）。
        ghost_min: u8,
        /// 幽灵音上限（缺省 50）。
        ghost_max: u8,
        /// 施加强度千分比 `0..=1000`（`1000` = 全额）。
        strength_permille: u16,
        /// 带内抖动幅度 ±n（缺省 3；seed 驱动、沿 tick 序阻尼）。
        jitter: u8,
        /// Optional selection filter (empty = whole clip).
        selection: NoteSelectionFilter,
    },
    /// **整片段和弦错开**（ROI #4）：同 `start_tick` 的和弦组内各音按方向
    ChordStaggerClip {
        /// 错开种子（同（种子，轨）⇒ 同一份错开）。
        seed: u64,
        /// 每步标称错开量（tick，1..=240）。
        stagger_ticks: u64,
        /// 错开方向（缺省 `Up` = 低音先、高音后）。
        direction: StaggerDirection,
        /// 每音附加抖动幅度 ±n tick（缺省 0）。
        jitter_ticks: u64,
    },
    /// **整片段复制**：克隆源片段的池条目（MIDI 与音频片段均可），
    DuplicateClip {
        /// 源片段身份；`None` = 读工具顶层 `clipId`/`clipName`。
        clip_id: Option<EntityId>,
        /// 新片段身份；`None` = `deterministic_id("clip-copy:{src}:{name}")`。
        new_clip_id: Option<EntityId>,
        /// 新片段显示名；`None` = `"{源名} copy"`。
        name: Option<String>,
        /// 目标音轨；`None` = 只进池子不摆放。
        track_id: Option<EntityId>,
        /// 摆放起点 tick；`track_id` 在场时必填。
        start_tick: Option<u64>,
        /// 摆放时值；`None` = 源片段内容跨度（MIDI = max(start+dur)，音频 = 源摆放时值）。
        duration_ticks: Option<u64>,
    },
    /// 修改力度。
    Velocity {
        /// 音符身份。
        note_id: EntityId,
        /// 新力度 `0..=127`。
        velocity: u8,
        /// 逐条目标片段；`None` = 信封 `clipId`/`clipName`（跨片段批量改力度用）。
        clip_id: Option<EntityId>,
    },
    /// 设置音符的**时间位置**（起点与时值），不改任何其他字段。
    SetTiming {
        /// 音符身份。
        note_id: EntityId,
        /// 新起点（tick）。
        start_tick: u64,
        /// 新时值（tick，必须 ≥ 1；`0` 由模型拒绝）。
        duration_ticks: u64,
    },
    /// 设置音符的**三个表现力字段**（[`Op::SetNoteExpression`]）：触发概率 / 连击 /
    SetNoteExpression {
        /// 音符身份。
        note_id: EntityId,
        /// 新触发概率（`None` = 清空 = 必然触发）。
        new_probability: Option<f32>,
        /// 新连击次数（`None` = 清空 = 等价于 1）。
        new_ratchet: Option<u8>,
        /// 新微时值偏移（`None` = 清空 = 无偏移）。
        new_micro_timing_ticks: Option<i16>,
    },
    /// 设置音符的**音高形状**（[`Op::SetNotePitchShape`]）：弯音曲线 ＋ 滑音。
    SetNotePitchShape {
        /// 音符身份。
        note_id: EntityId,
        /// 新弯音曲线（空 `Vec` = 清空 = 无弯音）。
        new_bend: Vec<(u64, i16)>,
        /// 新滑音（`None` = 清空 = 无滑音）。
        new_slide: Option<SlideConfig>,
    },
    /// 增删改**单个**弯音点（[`Op::SetNotePitchBendPoint`]，ADR-0019）。
    SetNotePitchBendPoint {
        /// 音符身份。
        note_id: EntityId,
        /// 弯音点所在的 tick（音符局部 tick：0 = 本音符起点，与
        /// `pitch_bend_curve` 的键同一坐标系；ADR-0012 D1）。
        tick: u64,
        /// 新的音分；`None` = 删除该 tick 的点。
        cents: Option<i16>,
    },
    /// 设置音符的逐音微分音偏移（[`Op::SetNoteDetune`]）。
    SetNoteDetune {
        /// 音符身份。
        note_id: EntityId,
        /// 新的音分偏移（`-1200.0..=1200.0`）；`None` = 清空 / 0 音分。
        detune_cents: Option<f32>,
    },
    /// 写**静态混音值**（[`Op::SetParam`]）：音轨音量 / 声相，或设备参数。
    SetParam {
        /// 可选的**逐条目标音轨**（`ops[].trackId`）；`None` = 回退到顶层 `trackId`
        track_id: Option<EntityId>,
        /// 目标（"有静态值"的三个变体）。
        lane: StaticLane,
        /// 目标值；`TrackVolume` 单位 dB（有限值），`TrackPan` ∈ -1.0..=1.0。
        /// `delta` 为真时这是**相对增量**：编译期逐实例读当前值相加，
        /// 保持各实例偏移（T-FIX-2020347）。
        value: f32,
        /// `value` 是相对增量（`ops[].delta`）而非绝对值（`ops[].value`）。
        delta: bool,
    },
    /// 写一个**音轨开关**（[`Op::SetTrackMute`] / [`Op::SetTrackSolo`] /
    SetTrackFlag {
        /// 可选的**逐条目标音轨**（`ops[].trackId`）；`None` = 回退到顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 哪个开关。
        flag: TrackFlag,
        /// 目标态。
        value: bool,
    },
    /// 写一条音轨的**延时**（[`Op::SetTrackDelay`]，单位：采样）。
    SetTrackDelay {
        /// 可选的**逐条目标音轨**（`ops[].trackId`）；`None` = 回退到顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 目标延时（采样；与 `delay_ms` 二选一，恰好一个为 `Some`）。
        delay_samples: Option<i32>,
        /// 目标延时（毫秒；与 `delay_samples` 二选一，恰好一个为 `Some`）。
        delay_ms: Option<f64>,
    },
    /// 写一条音轨的**调律偏移**（[`Op::SetTrackTune`]，单位：音分）。
    SetTrackTune {
        /// 可选的**逐条目标音轨**（`ops[].trackId`）；`None` = 回退到顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 修改前调律偏移（音分；占位，真值由 [`compile`] 从当前文档读）。
        old_tune_cents: f64,
        /// 修改后调律偏移（音分；必填，有限且在 ±100 内）。
        new_tune_cents: f64,
    },
    /// 设置**走带配置**（[`Op::SetTransportConfig`]）。
    SetTempo {
        /// 修改前的速度（BPM，来自当前文档）。
        old_bpm: f64,
        /// 修改后的速度（BPM）。
        new_bpm: f64,
    },
    /// 设置**作者署名**（[`Op::SetAuthor`]，顶层 `author`）。
    SetAuthor {
        /// 修改前的署名（来自当前文档）。
        old_author: String,
        /// 修改后的署名（NFC 规范形）。
        new_author: String,
        /// 原始输入经 NFC 归一化改写时的原始码点数（未改写为 `None`）；
        /// 供 warnings 披露归一化，不得静默改写（T-FIX-2021216）。
        nfc_normalized_from_codepoints: Option<usize>,
    },
    /// 设置**作品标题**（[`Op::SetTitle`]，顶层 `title`）。
    SetTitle {
        /// 修改前的标题（来自当前文档）。
        old_title: String,
        /// 修改后的标题（NFC 规范形）。
        new_title: String,
        /// 原始输入经 NFC 归一化改写时的原始码点数（未改写为 `None`）；
        /// 供 warnings 披露归一化，不得静默改写（T-FIX-2021216）。
        nfc_normalized_from_codepoints: Option<usize>,
    },
    /// 整体替换**歌词时间轴**（[`Op::SetLyrics`]，顶层 `lyrics`）。
    SetLyrics {
        /// 修改前的歌词时间轴（**占位**：真值由 [`compile`] 从当前文档读）。
        old_lines: Vec<yeban_model::lyrics::LyricLine>,
        /// 修改后的歌词时间轴（`lines` 形态的解析产物；`lrcText` 形态为空，
        new_lines: Vec<yeban_model::lyrics::LyricLine>,
        /// `lrcText` 形态的原文（`lines` 形态为 `None`）。
        lrc_text: Option<String>,
    },
    /// 设置**工程拍号**（[`Op::SetTimeSignature`]，顶层 `time_signature`）。
    SetTimeSignature {
        /// 修改前的拍号（来自当前文档）。
        old_time_signature: TimeSignature,
        /// 修改后的拍号（已过模型校验器）。
        new_time_signature: TimeSignature,
    },
    /// 设置**工程调号**（[`Op::SetKeySignature`]，顶层 `key_signature`）。
    SetKeySignature {
        /// 修改前的调号（来自当前文档）。
        old_key_signature: Option<KeySignature>,
        /// 修改后的调号（由 [`KeySignature::validate`] 判决，`None` 为清空）。
        new_key_signature: Option<KeySignature>,
    },
    /// 新增 / 修改 / 删除一个**速度映射点**（[`Op::SetTempoPoint`]，顶层 `tempo_map`）。
    SetTempoPoint {
        /// 映射点所在 tick（必须 ≥ 1）。
        tick: u64,
        /// 修改前的速度（**占位**：真值由 [`compile`] 从当前文档读）。
        old_bpm: Option<f64>,
        /// 修改后的速度（`None` = 删除该映射点）。
        new_bpm: Option<f64>,
    },
    /// 新增 / 修改 / 删除一个**拍号映射点**（[`Op::SetTimeSignaturePoint`]，顶层
    SetTimeSignaturePoint {
        /// 映射点所在 tick（必须 ≥ 1）。
        tick: u64,
        /// 修改前的拍号（**占位**：真值由 [`compile`] 从当前文档读）。
        old_time_signature: Option<TimeSignature>,
        /// 修改后的拍号（`None` = 删除该映射点）。
        new_time_signature: Option<TimeSignature>,
    },
    /// 设置**音轨名字**（[`Op::SetTrackName`]，寻址到一条音轨）。
    SetTrackName {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的名字（来自当前文档）。
        old_name: String,
        /// 修改后的名字。
        new_name: String,
    },
    /// 设置**走带配置**（[`Op::SetTransportConfig`]）。
    SetClipName {
        /// 目标片段身份。
        clip_id: EntityId,
        /// 修改前的显示名（来自当前文档）。
        old_name: String,
        /// 修改后的显示名。
        new_name: String,
    },
    /// 设置**音频片段增益**（[`Op::SetClipGain`]，寻址到一个 `clip_id`）。
    SetClipGain {
        /// 目标片段身份。
        clip_id: EntityId,
        /// 修改前的增益 (dB，来自当前文档)。
        old_gain_db: f32,
        /// 修改后的增益 (dB)。
        new_gain_db: f32,
    },
    /// 设置**音频片段混音附加参数与弹性参数**（反转 / 声像 / 混响送量 / 拉伸比 / 音高移动）。
    SetClipAudioExtras {
        /// 目标片段身份。
        clip_id: EntityId,
        /// 修改后的反转状态（缺省保留当前值）。
        new_reverse: Option<bool>,
        /// 修改后的声像（缺省保留当前值）。
        new_pan: Option<f32>,
        /// 修改后的混响送量 dB（缺省保留当前值）。
        new_send_db: Option<f32>,
        /// 修改后的弹性拉伸比（缺省保留当前值）。
        new_stretch_ratio: Option<f32>,
        /// 修改后的音高移动音分（缺省保留当前值）。
        new_pitch_shift_cents: Option<f32>,
    },
    /// 设置卷积设备的真实 IR 资产哈希（[`Op::SetDeviceIrAsset`]）。
    SetDeviceIrAsset {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改后的 IR 资产哈希（`None` = 回退合成 IR）。
        new_ir_asset: Option<String>,
    },
    /// 设置摆放**长度**（[`Op::SetClipPlacementDuration`]，寻址到一条音轨上的一个摆放）。
    SetClipPlacementDuration {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的长度（tick，来自当前文档）。
        old_duration_ticks: u64,
        /// 修改后的长度（tick，必须 ≥ 1）。
        new_duration_ticks: u64,
    },
    /// 设置一条摆放的**偏移**（[`Op::SetClipPlacementOffset`]，单位：采样）。
    SetClipPlacementOffset {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的偏移（采样，来自当前文档；`None` 视作 0）。
        old_offset_samples: i32,
        /// 修改后的偏移（采样，必须在
        new_offset_samples: i32,
    },
    /// 部分更新一条摆放的淡入/淡出（[`Op::SetClipPlacementFade`]；T-FIX-2020352）。
    SetClipPlacementFade {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的淡入（来自当前文档；`None` = 不淡入）。
        old_fade_in_ticks: Option<u64>,
        /// 修改前的淡出（来自当前文档；`None` = 不淡出）。
        old_fade_out_ticks: Option<u64>,
        /// 淡入三态：外层 `None` = 省略该键（保留现值）；`Some(None)` = 显式
        /// `null` 清除；`Some(Some(v))` = 设为 `v`。编译期对当前摆放解析。
        new_fade_in_ticks: Option<Option<u64>>,
        /// 淡出三态，同 `new_fade_in_ticks`。
        new_fade_out_ticks: Option<Option<u64>>,
    },
    /// 设置 / 清除摆放级舞台 cue 身份（[`Op::SetClipPlacementCue`]）。
    SetClipPlacementCue {
        /// 目标音轨（必填，与 schema `required` 一致；缺失在解析层以
        /// `missingField` 响亮拒绝，不按 placementId 推断轨道）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// cue 名三态：`None` 保留、`Some(None)` 清除、`Some(Some(v))` 设置。
        name: Option<Option<String>>,
        /// cue 号三态。
        number: Option<Option<String>>,
        /// cue 备注三态。
        notes: Option<Option<String>>,
        /// standby 值（`None` 保留）。
        standby: Option<bool>,
        /// 显式覆盖既有 cue：默认 false（改值默认拒绝，须传 true 并在回执披露旧值→新值）。
        overwrite: bool,
    },
    /// 设置**音轨色标**（[`Op::SetTrackColor`]，寻址到一条音轨）。
    SetTrackColor {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的色标（来自当前文档；`None` = 未设色；投影时回退品牌分支 `#2C3A63`）。
        old_color: Option<String>,
        /// 修改后的色标（`None` = 清除；回退品牌分支 `#2C3A63`）。
        new_color: Option<String>,
    },
    /// 给一条音轨**绑定采样器**（[`Op::SetTrackSampler`]，寻址到一条音轨）。
    SetTrackSampler {
        /// 目标音轨（`None` = 回退到顶层 `trackId`；两处都缺 ⇒ 缺参错误）。
        track_id: Option<EntityId>,
        /// 修改前的绑定（来自当前文档；`None` = 该轨本来不用采样器）。
        old_sampler: Option<SamplerBinding>,
        /// 修改后的绑定（`None` = 解绑）。
        new_sampler: Option<SamplerBinding>,
    },
    /// 切换**摆放静音**（[`Op::SetClipPlacementMuted`]，寻址到一条音轨上的一个摆放）。
    SetClipPlacementMuted {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的静音状态（来自当前文档）。
        old_muted: bool,
        /// 修改后的静音状态。
        new_muted: bool,
    },
    /// 切换**摆放独奏**（[`Op::SetClipPlacementSolo`]，寻址到一条音轨上的一个摆放）。
    SetClipPlacementSolo {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的独奏状态（来自当前文档）。
        old_solo: bool,
        /// 修改后的独奏状态。
        new_solo: bool,
    },
    /// **整体替换**一条摆放的循环配置（[`Op::SetClipPlacementLoop`]，`#336`）。
    SetClipPlacementLoop {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的**整份**循环配置（来自当前文档）。
        old_loop_config: LoopConfig,
        /// 修改后的**整份**循环配置（整体替换）。
        new_loop_config: LoopConfig,
    },
    /// 切换**设备旁通**（[`Op::SetDeviceBypassed`]，寻址到一条音轨上的一台设备）。
    SetDeviceBypassed {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的旁通状态（来自当前文档）。
        old_bypassed: bool,
        /// 修改后的旁通状态。
        new_bypassed: bool,
    },
    /// 设置**设备显示名**（[`Op::SetDeviceName`]，寻址到一条音轨上的一台设备）。
    SetDeviceName {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的显示名（来自当前文档）。
        old_name: String,
        /// 修改后的显示名。
        new_name: String,
    },
    /// ⚠ **目标不是音轨**：本形态不查顶层 `trackId`（与 `removeTrack` 同类，
    SetTransportConfig {
        /// 目标态的三个必填字段。
        new_config: TransportConfig,
        /// 可选节拍器音量覆盖（0..=100；None = 保持工程现值）。
        metronome_volume: Option<u8>,
    },
    /// 写一条**自动化泳道自己的属性**（[`Op::SetAutomationLane`] /
    SetLane {
        /// 目标与属性覆盖（或"取走"）。
        edit: LaneEdit,
        /// 自带的音轨身份（`ops[].trackId`；`None` = 用信封 `trackId`）。
        track_id: Option<EntityId>,
    },
    /// 取走**一个自动化点**（[`Op::RemoveAutomationPoint`]）。
    RemovePoint {
        /// 目标的分量（音轨身份由 [`compile`] 补上）。
        spec: LaneTargetSpec,
        /// 要取走的那一个点（文档上的 `tick` 或点的显式身份，恰好一个）。
        address: PointAddress,
        /// 自带的音轨身份（`ops[].trackId`；`None` = 用信封 `trackId`）。
        track_id: Option<EntityId>,
    },
    /// 取走**一个片段池条目**（[`Op::RemoveClip`]）。
    RemoveClip,
    /// 写一条**路由边**的静态增益（[`Op::SetRoutingGain`]）。
    SetRoutingGain {
        /// 路由边身份（本形态自带寻址）。
        edge_id: EntityId,
        /// 目标增益（dB）；`None` = 单位增益。
        gain_db: Option<f32>,
    },
    /// 断开**一条路由边**（[`Op::DisconnectRouting`]，即把这条边从
    DisconnectRouting {
        /// 路由边身份（本形态自带寻址）。
        edge_id: EntityId,
    },
    /// 新增**一条音轨**（[`Op::AddTrack`]，即把这条音轨加进 `project.tracks`）。
    AddTrack {
        /// 要新建的音轨（四个集合与两个可选字段已是空形状）。
        track: TrackV3,
        /// T-FIX-1731：`ops[].trackId` 省略时 = 批内序号，编译期据此确定性派生身份；
        derived_id_from_batch: Option<usize>,
    },
    /// **整轨复制**（与 GUI `track-duplicate` 同语义）：深拷贝源轨的片段池
    /// 条目/摆放/take 组/设备链/逐件链/自动化/宏映射与全部出边，全部换新
    /// 身份，新轨插在源轨正下方；录音准备与冻结不随复制，文件夹子轨、场景
    /// 插槽、指向源轨的入边与摆放 cue 不复制。
    DuplicateTrack {
        /// 源音轨身份（本形态自带寻址）。
        track_id: EntityId,
        /// 新音轨身份；`None` = `deterministic_id("track-copy:{src}:{name}")`。
        new_track_id: Option<EntityId>,
        /// 新音轨显示名；`None` = `"{源名} copy"`（重名自动加序号，不静默撞名）。
        name: Option<String>,
    },
    /// 新建**一个路由节点**（[`Op::AddRoutingNode`]，即把这个身份加进
    AddRoutingNode {
        /// 路由节点身份（本形态自带寻址）。
        node_id: EntityId,
    },
    /// 建立**一条路由边**（[`Op::ConnectRouting`]，即把这条边加进
    ConnectRouting {
        /// 边身份（本形态自带寻址）。
        edge_id: EntityId,
        /// 源节点（必须已在 `routing_graph.nodes` 里）。
        source_node: EntityId,
        /// 目标节点（必须已在 `routing_graph.nodes` 里）。
        destination_node: EntityId,
        /// 路由类型。
        kind: RoutingKind,
        /// 该边的增益（dB）；`None` = 单位增益。
        gain_db: Option<f32>,
    },
    /// 取走**一个路由节点**（[`Op::RemoveRoutingNode`]，即把这个身份从
    RemoveRoutingNode {
        /// 路由节点身份（音轨或总线；本形态自带寻址）。
        node_id: EntityId,
    },
    /// 取走**一个曲式段落**（[`Op::RemoveSection`]，即把这个身份从
    RemoveSection {
        /// 曲式段落身份（本形态自带寻址）。
        section_id: EntityId,
        /// ⭐ T-FIX-563：按名寻址的段落名（`sectionName`，与 `section_id` 二选一）。
        section_name: Option<String>,
    },
    /// 取走**一个场景**（[`Op::RemoveScene`]，即把这个身份从 `project.scenes` 取走）。
    RemoveScene {
        /// 场景身份（本形态自带寻址）。
        scene_id: EntityId,
    },
    /// **写入一个曲式段落**（[`Op::SetSection`]，`project.sections`）：新建
    SetSection {
        /// 段落身份（本形态自带寻址；新建与更新都必须给出）。
        section_id: EntityId,
        /// `true` = 新建（身份必须**不在**文档里，否则 `CONFLICT`）；
        create: bool,
        /// 属性覆盖（合并语义）。
        patch: SectionPatch,
    },
    /// **时间插入/波纹移位**：把 `at_tick` 起的 placements、sections、automation 点
    /// 原子地平移 `delta_ticks`（正 = 插入右移，负 = 删除左移）。编译成多条现有模型
    /// op，由 `Op::Batch` 作为单条历史提交 / 单步撤销施加。
    InsertTime {
        /// 波纹起点 tick（含）。
        at_tick: u64,
        /// 位移 tick（不能为 0；正右移，负左移）。
        delta_ticks: i64,
    },
    /// **改一条资产索引项**（[`Op::SetAsset`]，**更新**语义；`old_asset` 为 `Some`）。
    SetAsset {
        /// 资产身份（内容寻址的 CAS 键，本形态自带寻址）。
        asset_hash: AssetHash,
        /// 逐键覆盖（只含可改字段）。
        patch: AssetPatch,
    },
    /// **取走一条资产索引项**（[`Op::RemoveAsset`]，`project.assets` 里那一格）。
    RemoveAsset {
        /// 资产身份（内容寻址的 CAS 键，本形态自带寻址）。
        asset_hash: AssetHash,
    },
    /// **写入一个场景**（[`Op::SetScene`]）：新建（`create` 为真）或更新（合并）。
    SetScene {
        /// 场景身份（本形态自带寻址；新建与更新都必须给出）。
        scene_id: EntityId,
        /// `true` = 新建（身份必须**不在**文档里，否则 `CONFLICT`）；
        create: bool,
        /// 属性覆盖（合并语义）。
        patch: ScenePatch,
    },
    /// 取走**一条音轨**（[`Op::RemoveTrack`]，即把这个身份从 `project.tracks` 取走）。
    RemoveTrack {
        /// 音轨身份（本形态自带寻址）。
        track_id: EntityId,
    },
    /// 在一条音轨的设备链里**插入**一台设备（[`Op::InsertDevice`]）。
    InsertDevice {
        /// 目标音轨身份；`None` = 回退到工具顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 插槽下标；`None` = 追加到链尾。
        slot_index: Option<usize>,
        /// 被插入的完整设备定义。
        device: DeviceDefinition,
        /// T-FIX-732：`None` = 调用方显式给了 `deviceId`（逐字保留）；
        derive_device_id_from_batch: Option<usize>,
    },
    /// 从一条音轨的设备链里**取走**一台设备（[`Op::RemoveDevice`]）。
    RemoveDevice {
        /// 目标音轨身份；`None` = 回退到工具顶层 `trackId`。
        track_id: Option<EntityId>,
        /// 被取走的设备身份。
        device_id: EntityId,
    },
    /// 在设备链内**原子移动**一台设备（[`Op::MoveDevice`]）。
    MoveDevice {
        /// 目标音轨身份（本形态自带寻址）。
        track_id: EntityId,
        /// 移动前的槽位下标。
        from_slot: usize,
        /// 移动后的槽位下标（必须 `<` 设备链长度）。
        to_slot: usize,
    },
    /// **多轨区间删除关缝**（ripple delete，T-FIX-2020343）：删除 `[start_tick, end_tick)`
    /// 内的摆放/自动化点，切分跨界摆放，后续摆放及 `sections`/自动化点前移关缝；
    /// `track_ids: None` = 全部音轨；整批编译为一次原子 `Op::Batch`（单步历史）。
    DeleteRange {
        /// 删除区间起点（含，tick）。
        start_tick: u64,
        /// 删除区间终点（不含，tick，必须 > `start_tick`）。
        end_tick: u64,
        /// 目标音轨集合；`None` = 全部音轨。
        track_ids: Option<Vec<EntityId>>,
    },
}

impl NoteOp {
    /// 该操作在 `arguments.ops[].kind` 里的字面名字（错误信息与判据共用同一份真相）。
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Add { .. } => "add",
            Self::AddChord { .. } => ADD_CHORD_KIND,
            Self::AddNotes { .. } => ADD_NOTES_KIND,
            Self::Delete { .. } => "delete",
            Self::Move { .. } => "move",
            Self::TransposeClip { .. } => TRANSPOSE_CLIP_KIND,
            Self::ShiftClip { .. } => SHIFT_CLIP_KIND,
            Self::ScaleSnapClip { .. } => SCALE_SNAP_CLIP_KIND,
            Self::ModeTransformClip { .. } => MODE_TRANSFORM_CLIP_KIND,
            Self::QuantizeClip { .. } => QUANTIZE_CLIP_KIND,
            Self::InvertClip { .. } => INVERT_CLIP_KIND,
            Self::RetrogradeClip { .. } => RETROGRADE_CLIP_KIND,
            Self::SplitNote { .. } => "splitNote",
            Self::MergeNotes { .. } => "mergeNotes",
            Self::HumanizeClip { .. } => HUMANIZE_CLIP_KIND,
            Self::VelocityShapeClip { .. } => VELOCITY_SHAPE_CLIP_KIND,
            Self::ChordStaggerClip { .. } => CHORD_STAGGER_CLIP_KIND,
            Self::DuplicateClip { .. } => DUPLICATE_CLIP_KIND,
            Self::Velocity { .. } => "velocity",
            Self::SetTiming { .. } => SET_NOTE_TIMING_KIND,
            Self::SetNoteExpression { .. } => SET_NOTE_EXPRESSION_KIND,
            Self::SetNotePitchShape { .. } => SET_NOTE_PITCH_SHAPE_KIND,
            Self::SetNotePitchBendPoint { .. } => SET_PITCH_BEND_POINT_KIND,
            Self::SetNoteDetune { .. } => SET_NOTE_DETUNE_KIND,
            Self::SetParam { .. } => SET_PARAM_KIND,
            Self::SetTrackFlag { flag, .. } => flag.kind_name(),
            Self::SetTrackDelay { .. } => SET_TRACK_DELAY_KIND,
            Self::SetTrackTune { .. } => SET_TRACK_TUNE_KIND,
            Self::SetTransportConfig { .. } => SET_TRANSPORT_CONFIG_KIND,
            Self::SetTempo { .. } => SET_TEMPO_KIND,
            Self::SetAuthor { .. } => SET_AUTHOR_KIND,
            Self::SetTitle { .. } => SET_TITLE_KIND,
            Self::SetLyrics { .. } => SET_LYRICS_KIND,
            Self::SetTimeSignature { .. } => SET_TIME_SIGNATURE_KIND,
            Self::SetKeySignature { .. } => SET_KEY_SIGNATURE_KIND,
            Self::SetTempoPoint { .. } => SET_TEMPO_POINT_KIND,
            Self::SetTimeSignaturePoint { .. } => SET_TIME_SIGNATURE_POINT_KIND,
            Self::SetTrackName { .. } => SET_TRACK_NAME_KIND,
            Self::SetClipName { .. } => SET_CLIP_NAME_KIND,
            Self::SetClipGain { .. } => SET_CLIP_GAIN_KIND,
            Self::SetClipAudioExtras { .. } => SET_CLIP_AUDIO_EXTRAS_KIND,
            Self::SetDeviceIrAsset { .. } => SET_DEVICE_IR_ASSET_KIND,
            Self::SetDeviceName { .. } => SET_DEVICE_NAME_KIND,
            Self::SetDeviceBypassed { .. } => SET_DEVICE_BYPASSED_KIND,
            Self::SetClipPlacementMuted { .. } => SET_CLIP_PLACEMENT_MUTED_KIND,
            Self::SetClipPlacementSolo { .. } => SET_CLIP_PLACEMENT_SOLO_KIND,
            Self::SetClipPlacementLoop { .. } => SET_CLIP_PLACEMENT_LOOP_KIND,
            Self::SetTrackColor { .. } => SET_TRACK_COLOR_KIND,
            Self::SetTrackSampler { .. } => SET_TRACK_SAMPLER_KIND,
            Self::SetClipPlacementDuration { .. } => SET_CLIP_PLACEMENT_DURATION_KIND,
            Self::SetClipPlacementOffset { .. } => SET_CLIP_PLACEMENT_OFFSET_KIND,
            Self::SetClipPlacementFade { .. } => SET_CLIP_PLACEMENT_FADE_KIND,
            Self::SetClipPlacementCue { .. } => SET_CLIP_PLACEMENT_CUE_KIND,
            Self::SetLane { .. } => SET_AUTOMATION_LANE_KIND,
            Self::RemovePoint { .. } => REMOVE_AUTOMATION_POINT_KIND,
            Self::RemoveClip => REMOVE_CLIP_KIND,
            Self::SetRoutingGain { .. } => SET_ROUTING_GAIN_KIND,
            Self::ConnectRouting { .. } => CONNECT_ROUTING_KIND,
            Self::DisconnectRouting { .. } => DISCONNECT_ROUTING_KIND,
            Self::AddTrack { .. } => ADD_TRACK_KIND,
            Self::DuplicateTrack { .. } => DUPLICATE_TRACK_KIND,
            Self::AddRoutingNode { .. } => ADD_ROUTING_NODE_KIND,
            Self::RemoveRoutingNode { .. } => REMOVE_ROUTING_NODE_KIND,
            Self::RemoveSection { .. } => REMOVE_SECTION_KIND,
            Self::SetAsset { .. } => SET_ASSET_KIND,
            Self::RemoveAsset { .. } => REMOVE_ASSET_KIND,
            Self::RemoveScene { .. } => REMOVE_SCENE_KIND,
            Self::SetSection { .. } => SET_SECTION_KIND,
            Self::InsertTime { .. } => INSERT_TIME_KIND,
            Self::SetScene { .. } => SET_SCENE_KIND,
            Self::RemoveTrack { .. } => REMOVE_TRACK_KIND,
            Self::InsertDevice { .. } => INSERT_DEVICE_KIND,
            Self::RemoveDevice { .. } => REMOVE_DEVICE_KIND,
            Self::MoveDevice { .. } => MOVE_DEVICE_KIND,
            Self::DeleteRange { .. } => DELETE_RANGE_KIND,
        }
    }

    /// 该形态是否**读/写音符**（即是否必须真的施加在一条带音符的 MIDI 片段上）。
    #[must_use]
    pub const fn is_note_level(&self) -> bool {
        matches!(
            self,
            Self::Add { .. }
                | Self::AddChord { .. }
                | Self::AddNotes { .. }
                | Self::Delete { .. }
                | Self::Move { .. }
                | Self::Velocity { .. }
                | Self::SetTiming { .. }
                | Self::SetNoteExpression { .. }
                | Self::SetNotePitchShape { .. }
                | Self::SetNotePitchBendPoint { .. }
                | Self::SetNoteDetune { .. }
                | Self::TransposeClip { .. }
                | Self::ShiftClip { .. }
                | Self::ScaleSnapClip { .. }
                | Self::ModeTransformClip { .. }
                | Self::QuantizeClip { .. }
                | Self::InvertClip { .. }
                | Self::RetrogradeClip { .. }
                | Self::SplitNote { .. }
                | Self::MergeNotes { .. }
                | Self::HumanizeClip { .. }
                | Self::VelocityShapeClip { .. }
                | Self::ChordStaggerClip { .. }
        )
    }

    /// 该形态取走的是**一整条音轨实体**（而不是音轨上的一个属性 / 音符 / 摆放）。
    #[must_use]
    pub const fn is_track_entity_level(&self) -> bool {
        matches!(self, Self::RemoveTrack { .. })
    }

    /// 该形态改的是**一条音轨的设备链**（而不是音符 / 片段池 / 摆放 / 路由图 / 段落 /
    #[must_use]
    pub const fn is_device_level(&self) -> bool {
        matches!(
            self,
            Self::InsertDevice { .. } | Self::RemoveDevice { .. } | Self::MoveDevice { .. }
        )
    }

    /// 该形态的寻址**全部**在操作对象自己身上（不读工具顶层的 `trackId` / `clipId`）。
    #[must_use]
    pub const fn is_self_addressed(&self) -> bool {
        self.is_track_entity_level()
            || matches!(
                self,
                Self::InsertDevice {
                    track_id: Some(_),
                    ..
                } | Self::RemoveDevice {
                    track_id: Some(_),
                    ..
                } | Self::SetTempo { .. }
                    | Self::SetAuthor { .. }
                    | Self::SetTitle { .. }
                    | Self::SetLyrics { .. }
                    | Self::SetTimeSignature { .. }
                    | Self::SetKeySignature { .. }
                    | Self::SetTempoPoint { .. }
                    | Self::SetTimeSignaturePoint { .. }
                    | Self::SetTransportConfig { .. }
                    | Self::RemoveSection { .. }
                    | Self::RemoveScene { .. }
                    | Self::SetSection { .. }
                    | Self::InsertTime { .. }
                    | Self::SetAsset { .. }
                    | Self::RemoveAsset { .. }
                    | Self::SetScene { .. }
                    | Self::SetClipName { .. }
                    | Self::SetClipGain { .. }
                    | Self::SetClipAudioExtras { .. }
                    | Self::SetClipPlacementCue { .. }
                    | Self::DeleteRange { .. }
                    | Self::DuplicateTrack { .. }
            )
    }

    /// 批内**每一条**都是音轨实体级形态（[`Op::RemoveTrack`] 的写侧）。
    #[must_use]
    pub fn all_track_entity_level(ops: &[Self]) -> bool {
        !ops.is_empty() && ops.iter().all(Self::is_track_entity_level)
    }

    /// 批内第一条**设备形态但没给** `ops[].trackId` 的下标（T-FIX-652）。
    #[must_use]
    pub fn first_device_without_track(ops: &[Self]) -> Option<usize> {
        ops.iter().position(|op| {
            matches!(
                op,
                Self::InsertDevice { track_id: None, .. }
                    | Self::RemoveDevice { track_id: None, .. }
            )
        })
    }

    /// 批内**每一条**的寻址都在操作对象自己身上（[`Self::is_self_addressed`]）。
    #[must_use]
    pub fn all_self_addressed(ops: &[Self]) -> bool {
        !ops.is_empty() && ops.iter().all(Self::is_self_addressed)
    }

    /// 该形态**本条**是否自带了目标音轨（`ops[].trackId` 给了值）。
    #[must_use]
    pub const fn addresses_own_track(&self) -> bool {
        matches!(
            self,
            Self::SetParam {
                track_id: Some(_),
                ..
            } | Self::SetTrackFlag {
                track_id: Some(_),
                ..
            } | Self::SetTrackDelay {
                track_id: Some(_),
                ..
            } | Self::SetTrackTune {
                track_id: Some(_),
                ..
            } | Self::InsertDevice {
                track_id: Some(_),
                ..
            } | Self::RemoveDevice {
                track_id: Some(_),
                ..
            } | Self::SetDeviceBypassed { .. }
                | Self::SetDeviceName { .. }
                | Self::SetDeviceIrAsset { .. }
                | Self::MoveDevice { .. }
                | Self::SetClipPlacementDuration { .. }
                | Self::SetClipPlacementOffset { .. }
                | Self::SetClipPlacementFade { .. }
                | Self::SetClipPlacementMuted { .. }
                | Self::SetClipPlacementSolo { .. }
                | Self::SetClipPlacementLoop { .. }
                | Self::SetLane {
                    track_id: Some(_),
                    ..
                }
                | Self::RemovePoint {
                    track_id: Some(_),
                    ..
                }
                | Self::SetTrackName { .. }
                | Self::SetTrackColor { .. }
                | Self::SetTrackSampler {
                    track_id: Some(_),
                    ..
                }
                | Self::DuplicateClip {
                    track_id: Some(_),
                    ..
                }
        )
    }

    /// 批内**每一条**的音轨寻址都在操作对象自己身上（自带 `trackId`）。
    #[must_use]
    pub fn all_ops_address_their_own_track(ops: &[Self]) -> bool {
        !ops.is_empty()
            && ops.iter().all(|op| {
                op.is_self_addressed()
                    || op.addresses_own_track()
                    || op.is_routing_level()
                    || matches!(op, Self::AddTrack { .. })
            })
    }

    /// 该形态自带的**必填**目标音轨身份（不是从顶层回退的覆盖写法）。
    /// 用于在顶层也给了 `trackId`/`trackName`/`trackIndex` 时核对两处一致，
    /// 避免顶层 trackId 与 op trackId 不同却被静默忽略（ISS-MY64GFHC-A20B10）。
    #[must_use]
    pub const fn required_track_id(&self) -> Option<EntityId> {
        match self {
            Self::SetTrackName { track_id, .. }
            | Self::SetDeviceIrAsset { track_id, .. }
            | Self::SetClipPlacementDuration { track_id, .. }
            | Self::SetClipPlacementOffset { track_id, .. }
            | Self::SetClipPlacementFade { track_id, .. }
            | Self::SetClipPlacementCue { track_id, .. }
            | Self::SetTrackColor { track_id, .. }
            | Self::SetClipPlacementMuted { track_id, .. }
            | Self::SetClipPlacementSolo { track_id, .. }
            | Self::SetClipPlacementLoop { track_id, .. }
            | Self::SetDeviceBypassed { track_id, .. }
            | Self::SetDeviceName { track_id, .. }
            | Self::DuplicateTrack { track_id, .. }
            | Self::RemoveTrack { track_id }
            | Self::MoveDevice { track_id, .. } => Some(*track_id),
            _ => None,
        }
    }

    /// 该形态**读**工具顶层的 `clipId`（`#177` 坑④：`clipId` 从无条件必填改成条件必需）。
    #[must_use]
    pub const fn reads_envelope_clip(&self) -> bool {
        if let Self::Delete { clip_id, .. } = self {
            return clip_id.is_none();
        }
        if let Self::Velocity { clip_id, .. } = self {
            return clip_id.is_none();
        }
        if let Self::RetrogradeClip { clip_ids, .. } = self {
            return clip_ids.is_none();
        }
        if let Self::DuplicateClip { clip_id, .. } = self {
            return clip_id.is_none();
        }
        matches!(
            self,
            Self::Add { .. }
                | Self::AddChord { .. }
                | Self::AddNotes { .. }
                | Self::Delete { .. }
                | Self::Move { .. }
                | Self::Velocity { .. }
                | Self::SetTiming { .. }
                | Self::SetNoteExpression { .. }
                | Self::SetNotePitchShape { .. }
                | Self::SetNotePitchBendPoint { .. }
                | Self::SetNoteDetune { .. }
                | Self::TransposeClip { .. }
                | Self::ShiftClip { .. }
                | Self::ScaleSnapClip { .. }
                | Self::ModeTransformClip { .. }
                | Self::QuantizeClip { .. }
                | Self::InvertClip { .. }
                | Self::RetrogradeClip { .. }
                | Self::SplitNote { .. }
                | Self::MergeNotes { .. }
                | Self::HumanizeClip { .. }
                | Self::VelocityShapeClip { .. }
                | Self::ChordStaggerClip { .. }
                | Self::DuplicateClip { .. }
                | Self::RemoveClip
        )
    }

    /// 批内第一条带 `clipIds` 的 `retrogradeClip` 的首个目标片段
    /// （顶层 `trackId`/`clipId` 都省略时按其摆放轨推导信封音轨）。
    #[must_use]
    pub fn first_retrograde_batch_clip(ops: &[Self]) -> Option<EntityId> {
        ops.iter().find_map(|op| match op {
            Self::RetrogradeClip {
                clip_ids: Some(targets),
                ..
            } => targets.first().copied(),
            _ => None,
        })
    }

    /// 批内**有没有**形态读顶层 `clipId`。
    #[must_use]
    pub fn envelope_clip_required(ops: &[Self]) -> bool {
        ops.iter().any(Self::reads_envelope_clip)
    }

    /// 本批里**读**顶层 `clipId` 的 kind（按出现顺序、去重）——
    #[must_use]
    pub fn envelope_clip_kinds(ops: &[Self]) -> Vec<&'static str> {
        let mut kinds: Vec<&'static str> = Vec::new();
        for kind in ops
            .iter()
            .filter(|op| op.reads_envelope_clip())
            .map(Self::kind_name)
        {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }

    /// 该形态**读**工具顶层的 `trackId`。
    #[must_use]
    pub fn reads_envelope_track(&self) -> bool {
        !(self.is_self_addressed()
            || self.addresses_own_track()
            || self.is_routing_level()
            || matches!(
                self,
                Self::AddTrack { .. }
                    | Self::RemoveClip
                    | Self::TransposeClip { .. }
                    | Self::ShiftClip { .. }
                    | Self::ScaleSnapClip { .. }
                    | Self::ModeTransformClip { .. }
                    | Self::QuantizeClip { .. }
                    | Self::InvertClip { .. }
                    | Self::RetrogradeClip { .. }
                    | Self::SplitNote { .. }
                    | Self::MergeNotes { .. }
                    | Self::HumanizeClip { .. }
                    | Self::VelocityShapeClip { .. }
                    | Self::ChordStaggerClip { .. }
            ))
    }

    /// 批内**读**顶层 `trackId` 的 kind（按出现顺序、去重）——
    #[must_use]
    pub fn envelope_track_kinds(ops: &[Self]) -> Vec<&'static str> {
        let mut kinds: Vec<&'static str> = Vec::new();
        for kind in ops
            .iter()
            .filter(|op| op.reads_envelope_track())
            .map(Self::kind_name)
        {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }

    /// 批内第一条读顶层 `trackId` 的 op 下标（缺参报文用 `opIndex` 点名）。
    #[must_use]
    pub fn first_op_needing_envelope_track(ops: &[Self]) -> Option<usize> {
        ops.iter().position(Self::reads_envelope_track)
    }

    /// 该形态改的是**路由图**（而不是音符 / 音轨 / 泳道 / 片段池 / 段落）。
    #[must_use]
    pub const fn is_routing_level(&self) -> bool {
        matches!(
            self,
            Self::SetRoutingGain { .. }
                | Self::ConnectRouting { .. }
                | Self::DisconnectRouting { .. }
                | Self::AddRoutingNode { .. }
                | Self::RemoveRoutingNode { .. }
        )
    }

    /// 该形态改的是**曲式段落**（而不是音符 / 音轨 / 泳道 / 片段池 / 路由图）。
    #[must_use]
    pub const fn is_section_level(&self) -> bool {
        matches!(self, Self::RemoveSection { .. } | Self::SetSection { .. })
    }

    /// 该形态改的是**场景**（而不是音符 / 音轨 / 泳道 / 片段池 / 路由图 / 曲式段落）。
    #[must_use]
    pub const fn is_scene_level(&self) -> bool {
        matches!(self, Self::RemoveScene { .. } | Self::SetScene { .. })
    }

    /// 该形态改的是**工程资产索引**（而不是音符 / 音轨 / 泳道 / 片段池 / 路由图 /
    #[must_use]
    pub const fn is_asset_level(&self) -> bool {
        matches!(self, Self::RemoveAsset { .. } | Self::SetAsset { .. })
    }
}

/// 解析 `arguments.ops`（默认 zh-CN；会话语言走 [`parse_ops_with_locale`]）。
pub fn parse_ops(value: &Value) -> Result<Vec<NoteOp>, Fault> {
    parse_ops_with_locale(value, Locale::default())
}

/// Where an expanded op came from in the caller's submitted `ops[]`:
/// the submitted index, plus the batch key, element index and id when it
/// was expanded from a `placementIds`/`trackIds` multiselect
/// (ISS-MYA1Z0LN-675E12, ISS-MYB5ZOI0-F7CCCF: error attribution must
/// name the submitted op and exact batch element, not the expansion
/// position).
#[derive(Clone, Debug)]
pub struct OpOrigin {
    /// Index in the caller's submitted `ops[]`.
    pub source_index: usize,
    /// Batch key (`placementIds`/`trackIds`), the element's index in that
    /// submitted array, and this member's id, when expanded from a
    /// multiselect op.
    pub batch: Option<(&'static str, usize, String)>,
}

/// 同 [`parse_ops`]，空数组类错误按会话语言（ISS-MY9ZQ5B1-D2583A）。
pub fn parse_ops_with_locale(value: &Value, locale: Locale) -> Result<Vec<NoteOp>, Fault> {
    Ok(parse_ops_attributed_with_locale(value, locale)?
        .into_iter()
        .map(|(op, _)| op)
        .collect())
}

/// [`parse_ops_with_locale`] keeping each expanded op's [`OpOrigin`].
pub fn parse_ops_attributed_with_locale(
    value: &Value,
    locale: Locale,
) -> Result<Vec<(NoteOp, OpOrigin)>, Fault> {
    let Value::Array(items) = value else {
        return Err(Fault::invalid_param_msg(
            locale.render(Msg::OpsNotArray, &[]),
        ));
    };
    if items.is_empty() {
        return Err(Fault::invalid_param_msg(locale.render(Msg::OpsEmpty, &[])));
    }
    let mut parsed = Vec::with_capacity(items.len());
    let mut failures: Vec<CollectedParseFailure> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match expand_batch_note_op(item, index, locale) {
            Ok(expanded) => {
                for single in expanded {
                    match parse_one(&single.value, index) {
                        Ok(op) => parsed.push((
                            op,
                            OpOrigin {
                                source_index: index,
                                batch: single.batch.clone(),
                            },
                        )),
                        Err(mut fault) => {
                            annotate_parse_failure(
                                &mut fault,
                                item,
                                single.batch.as_ref().map(|(key, _, _)| *key),
                            );
                            collect_parse_failure(&mut failures, index, fault, single.batch);
                        }
                    }
                }
            }
            Err(fault) => failures.push(CollectedParseFailure::plain(index, fault)),
        }
    }
    if failures.is_empty() {
        return Ok(parsed);
    }
    Err(batch_failures_fault(
        failures
            .into_iter()
            .map(CollectedParseFailure::finish)
            .collect(),
    ))
}

/// One op after batch expansion; `batch` carries the batch key
/// (`placementIds`/`trackIds`) and this entry's id when the caller used
/// the batch form, so same-cause failures can collapse into one entry
/// instead of repeating per id (T-FIX-2020350: 512 ids produced 512
/// identical errors / a 285246-char response).
struct ExpandedNoteOp {
    value: Value,
    batch: Option<(&'static str, usize, String)>,
}

/// Bounded sample of affected ids disclosed on a collapsed batch error;
/// the total is always disclosed alongside it, never silently dropped.
const MAX_AFFECTED_ID_SAMPLE: usize = 8;

/// A parse failure being collected; batch-expanded failures with an
/// identical fault from the same original op merge into one entry with
/// an affected-id count and bounded sample.
struct CollectedParseFailure {
    index: usize,
    fault: Fault,
    batch_key: Option<&'static str>,
    affected: usize,
    sample: Vec<String>,
}

impl CollectedParseFailure {
    fn plain(index: usize, fault: Fault) -> Self {
        Self {
            index,
            fault,
            batch_key: None,
            affected: 0,
            sample: Vec::new(),
        }
    }

    fn finish(mut self) -> (usize, Fault) {
        if let Some(batch_key) = self.batch_key
            && let Some(data) = fault_data_mut(&mut self.fault)
        {
            let omitted = self.affected - self.sample.len();
            data.insert("batchField".to_owned(), Value::from(batch_key));
            data.insert("affectedIdCount".to_owned(), Value::from(self.affected));
            data.insert(
                "affectedIdsSample".to_owned(),
                Value::from(std::mem::take(&mut self.sample)),
            );
            data.insert("affectedIdsTruncated".to_owned(), Value::from(omitted > 0));
            data.insert("omittedAffectedIdCount".to_owned(), Value::from(omitted));
        }
        (self.index, self.fault)
    }
}

fn collect_parse_failure(
    failures: &mut Vec<CollectedParseFailure>,
    index: usize,
    fault: Fault,
    batch: Option<(&'static str, usize, String)>,
) {
    let Some((batch_key, _, id)) = batch else {
        failures.push(CollectedParseFailure::plain(index, fault));
        return;
    };
    if let Some(existing) = failures.iter_mut().find(|entry| {
        entry.index == index && entry.batch_key == Some(batch_key) && entry.fault == fault
    }) {
        existing.affected += 1;
        if existing.sample.len() < MAX_AFFECTED_ID_SAMPLE {
            existing.sample.push(id);
        }
        return;
    }
    failures.push(CollectedParseFailure {
        index,
        fault,
        batch_key: Some(batch_key),
        affected: 1,
        sample: vec![id],
    });
}

/// Mutable structured data of a domain fault, created when absent.
fn fault_data_mut(fault: &mut Fault) -> Option<&mut Map<String, Value>> {
    let Fault::Domain { data, .. } = fault else {
        return None;
    };
    if !matches!(data, Some(Value::Object(_))) {
        *data = Some(Value::Object(Map::new()));
    }
    match data {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// Locate a parse failure on the op the caller actually sent: carry its
/// addressing ids (`clipId`/`placementId`/`trackId`) so a batch error
/// names the bad op's target, and when the batch form was used make the
/// supported-keys list name the batch key itself (`placementIds` was
/// missing from it, T-FIX-2020350).
fn annotate_parse_failure(fault: &mut Fault, item: &Value, batch_key: Option<&'static str>) {
    if let Some(batch_key) = batch_key
        && let Fault::Domain { message, data, .. } = fault
        && let Some(Value::Object(map)) = data.as_mut()
    {
        // T-FIX-2020545 / ISS-MY9VVMPH-EF2034：轨开关 op 的支持集键名是
        // `supportedFlagFields`，与 `supportedFields` 同样必须点名批量键。
        for supported_key in ["supportedFields", "supportedFlagFields"] {
            if let Some(Value::Array(supported)) = map.get_mut(supported_key)
                && !supported.iter().any(|key| key.as_str() == Some(batch_key))
            {
                supported.push(Value::from(batch_key));
                if let Some(close) = message.rfind(']') {
                    message.insert_str(close, &format!(", \"{batch_key}\""));
                }
            }
        }
    }
    let Some(object) = item.as_object() else {
        return;
    };
    if let Some(data) = fault_data_mut(fault) {
        for key in ["clipId", "placementId", "trackId"] {
            if let Some(id) = object.get(key).and_then(Value::as_str) {
                data.entry(key.to_owned())
                    .or_insert_with(|| Value::from(id));
            }
        }
    }
}

/// Expand batch `trackIds` (on `setTrackMute`/`setTrackSolo`) or `placementIds`
/// (on `setClipPlacementFade`/`Muted`/`Solo`) into individual op objects before
/// normal validation so all existing checks and duplicate guards apply uniformly.
fn expand_batch_note_op(
    item: &Value,
    index: usize,
    locale: Locale,
) -> Result<Vec<ExpandedNoteOp>, Fault> {
    let Some(obj) = item.as_object() else {
        return Ok(vec![ExpandedNoteOp {
            value: item.clone(),
            batch: None,
        }]);
    };
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
    let (batch_key, single_key) = match kind {
        SET_TRACK_MUTE_KIND | SET_TRACK_SOLO_KIND if obj.contains_key("trackIds") => {
            ("trackIds", "trackId")
        }
        SET_CLIP_PLACEMENT_FADE_KIND
        | SET_CLIP_PLACEMENT_MUTED_KIND
        | SET_CLIP_PLACEMENT_SOLO_KIND
            if obj.contains_key("placementIds") =>
        {
            ("placementIds", "placementId")
        }
        _ => {
            return Ok(vec![ExpandedNoteOp {
                value: item.clone(),
                batch: None,
            }]);
        }
    };
    if obj.contains_key(single_key) {
        return Err(Fault::invalid_param_msg(locale.render(
            Msg::OpsBatchMutuallyExclusive,
            &[&index.to_string(), batch_key, single_key],
        )));
    }
    let Some(Value::Array(ids)) = obj.get(batch_key) else {
        return Err(Fault::invalid_param_msg(
            locale.render(Msg::OpsBatchNotArray, &[&index.to_string(), batch_key]),
        ));
    };
    if ids.is_empty() {
        return Err(Fault::invalid_param_msg(
            locale.render(Msg::OpsBatchEmpty, &[&index.to_string(), batch_key]),
        ));
    }
    if ids.len() > MAX_BATCH_IDS {
        return Err(Fault::invalid_param_msg(locale.render(
            Msg::OpsBatchTooLarge,
            &[
                &index.to_string(),
                batch_key,
                &ids.len().to_string(),
                &MAX_BATCH_IDS.to_string(),
                &MAX_BATCH_IDS.to_string(),
            ],
        )));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for (element_index, id_val) in ids.iter().enumerate() {
        let Some(id_str) = id_val.as_str() else {
            return Err(Fault::invalid_param_msg(locale.render(
                Msg::OpsBatchEntryNotString,
                &[&index.to_string(), batch_key],
            )));
        };
        if !seen.insert(id_str.to_owned()) {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "`ops[{index}].{batch_key}` 含重复 id `{}`；同一批同一目标只写一次（重复项不会静默去重）",
                    bounded_echo(id_str)
                ),
                "field": format!("ops[{index}].{batch_key}"),
                "reason": "duplicateBatchId",
                "duplicateId": id_str,
            ));
        }
        let mut cloned = obj.clone();
        cloned.remove(batch_key);
        cloned.insert(single_key.to_owned(), Value::from(id_str));
        out.push(ExpandedNoteOp {
            value: Value::Object(cloned),
            batch: Some((batch_key, element_index, id_str.to_owned())),
        });
    }
    Ok(out)
}

/// Upper bound on per-op entries in an aggregated batch error; the total
/// is always disclosed (`errorCount` + `errorsTruncated` +
/// `omittedErrorCount`) so truncation is never silent (T-FIX-2020349).
const MAX_AGGREGATED_OP_ERRORS: usize = 32;

/// 把多条 `ops[i]` 失败合成一个**可一次修正**的载荷。
fn ops_validation_failed(failures: Vec<(usize, Fault)>) -> Fault {
    let count = failures.len();
    let first_index = failures.first().map_or(0, |(index, _)| *index);
    let mut errors: Vec<Value> = Vec::with_capacity(count.min(MAX_AGGREGATED_OP_ERRORS));
    // Large aggregates use lean entries (opIndex/reason/field + addressing
    // scalars) so 32 bad ops stay within a few thousand chars; small
    // aggregates keep the full entry shape (T-FIX-2020349).
    let lean = count > 8;
    for (index, fault) in failures.into_iter().take(MAX_AGGREGATED_OP_ERRORS) {
        let mut detail = Map::new();
        detail.insert("opIndex".to_owned(), Value::from(index));
        match fault {
            Fault::Domain {
                code,
                message,
                data,
            } => {
                if !lean {
                    detail.insert("code".to_owned(), Value::from(code.as_str()));
                    detail.insert("message".to_owned(), Value::from(message));
                }
                if let Some(Value::Object(data)) = data {
                    let keys: &[&str] = if lean {
                        &[
                            "reason",
                            "field",
                            "slotIndex",
                            "paramIndex",
                            "clipId",
                            "placementId",
                            "batchField",
                            "batchId",
                            "batchIndex",
                            "path",
                            "affectedIdCount",
                            "lane",
                            "min",
                            "max",
                            "currentValue",
                            "requestedDelta",
                            "paramName",
                            "deviceId",
                        ]
                    } else {
                        &[
                            "reason",
                            "field",
                            "received",
                            "expected",
                            "accepted",
                            "trackId",
                            "clipId",
                            "placementId",
                            "slotIndex",
                            "paramIndex",
                            "unsupportedFields",
                            "supportedFields",
                            "batchField",
                            "batchId",
                            "batchIndex",
                            "path",
                            "affectedIdCount",
                            "affectedIdsSample",
                            "affectedIdsTruncated",
                            "omittedAffectedIdCount",
                            "lane",
                            "min",
                            "max",
                            "currentValue",
                            "requestedDelta",
                            "paramName",
                            "deviceId",
                        ]
                    };
                    for key in keys {
                        if let Some(value) = data.get(*key) {
                            detail.insert((*key).to_owned(), value.clone());
                        }
                    }
                    // A small scalar `received` stays useful even in lean
                    // entries; a large one would re-inflate the response.
                    if lean
                        && let Some(value) = data.get("received")
                        && value.to_string().len() <= 64
                    {
                        detail.insert("received".to_owned(), value.clone());
                    }
                }
            }
            Fault::Impl { error } => {
                if !lean {
                    detail.insert("code".to_owned(), Value::from(error.code));
                    detail.insert("message".to_owned(), Value::from(error.message));
                }
            }
        }
        if !lean && !detail.contains_key("path") {
            let path = detail.get("field").and_then(Value::as_str).map_or_else(
                || format!("ops[{index}]"),
                |field| format!("ops[{index}].{field}"),
            );
            detail.insert("path".to_owned(), Value::from(path));
        }
        errors.push(Value::Object(detail));
    }
    let omitted = count - errors.len();
    fault_json!(invalid_param, format!("ops 有 {count} 处可定位错误；按 errors[] 逐条修正后重试"), "reason": "opsValidationFailed",
            "field": "ops",
            "path": "ops",
            "opIndex": first_index,
            "errorCount": count,
            "errors": errors,
            "errorsTruncated": omitted > 0,
            "omittedErrorCount": omitted,
            "stateChanged": false,
            "retryable": false,)
}

/// 缺 `kind` 的错误：裸音符对象（含有音符字段却没有 `kind`）要**指名包装形态**。
fn missing_kind(object: &Map<String, Value>) -> Fault {
    const BARE_NOTE_KEYS: [&str; 3] = ["startTick", "pitch", "durationTicks"];
    if BARE_NOTE_KEYS.iter().any(|key| object.contains_key(*key)) {
        return fault_json!(invalid_param, "ops 元素缺少 `kind`：该对象含有音符字段（startTick/pitch/durationTicks），看起来是裸音符对象；音符须包成 `{\"kind\":\"add\",\"note\":{\"startTick\":0,\"pitch\":60,\"durationTicks\":480}}` 再传，裸音符对象不是合法的操作形态", "reason": "bareNoteNeedsAddWrapper",
                "hint": "把裸音符包成 {\"kind\":\"add\",\"note\":{...}} 再传",);
    }
    missing("kind", "字符串")
}

/// 解析单个操作。`index` 是批内序号（T-FIX-732 确定性身份派生的输入之一）。
fn parse_one(item: &Value, index: usize) -> Result<NoteOp, Fault> {
    let object = item.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`ops` 的元素必须是对象, 实际收到 {item}"))
    })?;
    let kind = match object.get("kind").and_then(Value::as_str) {
        Some(kind) => kind,
        None => return Err(missing_kind(object)),
    };
    match kind {
        "add" => {
            // ISS-MXUH88Q0-2B9977: reject unknown op-level keys (e.g. misplaced trackId).
            reject_unknown_keys(object, &["kind", "note"], "add", "unknownAddField")?;
            let note = object
                .get("note")
                .and_then(Value::as_object)
                .ok_or_else(|| missing("note", "对象"))?;
            Ok(NoteOp::Add {
                note: Box::new(parse_note(note)?),
            })
        }
        ADD_CHORD_KIND => {
            reject_unknown_keys(
                object,
                &ADD_CHORD_FIELDS,
                ADD_CHORD_KIND,
                "unknownAddChordField",
            )?;
            Ok(NoteOp::AddChord {
                notes: parse_note_batch(object, ADD_CHORD_KIND, index, true)?,
            })
        }
        ADD_NOTES_KIND => {
            reject_unknown_keys(
                object,
                &ADD_NOTES_FIELDS,
                ADD_NOTES_KIND,
                "unknownAddNotesField",
            )?;
            Ok(NoteOp::AddNotes {
                notes: parse_note_batch(object, ADD_NOTES_KIND, index, false)?,
            })
        }
        "delete" => {
            // ISS-MXUH88Q0-2B9977: reject unknown op-level keys on delete.
            reject_unknown_keys(
                object,
                &["kind", "noteId", "clipId"],
                "delete",
                "unknownDeleteField",
            )?;
            Ok(NoteOp::Delete {
                note_id: read_id(object, "noteId")?,
                clip_id: read_optional_id(object, "clipId")?,
            })
        }
        "move" => {
            reject_move_fields(object)?;
            if !object.contains_key("deltaTick") && !object.contains_key("deltaPitch") {
                return Err(fault_json!(invalid_param, format!(
                        "`ops[{index}].move` 至少要给 `deltaTick` 或 `deltaPitch` 之一（缺的按 0）"
                    ), "reason": "moveNeedsDelta", "field": format!("ops[{index}].deltaTick"),
                    "opIndex": index,
                    "hint": "只改音高写 deltaPitch，只改时间写 deltaTick；两个都缺则没有可执行的动作",));
            }
            let delta_tick = if object.contains_key("deltaTick") {
                read_i64(object, "deltaTick")?
            } else {
                0
            };
            let delta_pitch = if object.contains_key("deltaPitch") {
                read_i8(object, "deltaPitch")?
            } else {
                0
            };
            Ok(NoteOp::Move {
                note_id: read_id(object, "noteId")?,
                delta_tick,
                delta_pitch,
                clip_id: None,
            })
        }
        TRANSPOSE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &TRANSPOSE_CLIP_FIELDS,
                TRANSPOSE_CLIP_KIND,
                "unknownTransposeClipField",
            )?;
            Ok(NoteOp::TransposeClip {
                delta_pitch: read_i8(object, TRANSPOSE_CLIP_DELTA_FIELD)?,
                selection: parse_selection_filter(object, TRANSPOSE_CLIP_KIND)?,
            })
        }
        SHIFT_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &SHIFT_CLIP_FIELDS,
                SHIFT_CLIP_KIND,
                "unknownShiftClipField",
            )?;
            if !object.contains_key("deltaTick") && !object.contains_key("deltaPitch") {
                return Err(fault_json!(invalid_param, format!(
                        "`ops[{index}].shiftClip` 至少要给 `deltaTick` 或 `deltaPitch` 之一（缺的按 0）"
                    ), "reason": "shiftClipNeedsDelta", "field": format!("ops[{index}].deltaTick"),
                    "opIndex": index,
                    "hint": "只改音高写 deltaPitch（或用 transposeClip），只改时间写 deltaTick",));
            }
            Ok(NoteOp::ShiftClip {
                delta_tick: if object.contains_key("deltaTick") {
                    read_i64(object, "deltaTick")?
                } else {
                    0
                },
                delta_pitch: if object.contains_key("deltaPitch") {
                    read_i8(object, "deltaPitch")?
                } else {
                    0
                },
                selection: parse_selection_filter(object, SHIFT_CLIP_KIND)?,
            })
        }
        SCALE_SNAP_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &SCALE_SNAP_CLIP_FIELDS,
                SCALE_SNAP_CLIP_KIND,
                "unknownScaleSnapClipField",
            )?;
            Ok(NoteOp::ScaleSnapClip {
                root_pitch_class: parse_root_pitch_class(object)?,
                scale: parse_scale_or_mode(object, "scale", "mode")?,
                tie_policy: parse_tie_policy(object)?,
                duplicate_policy: parse_duplicate_policy(object)?,
                selection: parse_selection_filter(object, SCALE_SNAP_CLIP_KIND)?,
                clip_ids: parse_clip_ids(object)?,
            })
        }
        MODE_TRANSFORM_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &MODE_TRANSFORM_CLIP_FIELDS,
                MODE_TRANSFORM_CLIP_KIND,
                "unknownModeTransformClipField",
            )?;
            let root_pitch_class = parse_root_pitch_class(object)?;
            let from_mode = parse_scale_or_mode(object, "fromMode", "fromScale")?;
            let to_mode = parse_scale_or_mode(object, "toMode", "toScale")?;
            if from_mode.intervals().len() != to_mode.intervals().len() {
                return Err(fault_json!(
                    invalid_param,
                    format!(
                        "`fromMode` ({}) 与 `toMode` ({}) 音数不同（{} vs {}），同度数映射无定义",
                        from_mode.as_str(),
                        to_mode.as_str(),
                        from_mode.intervals().len(),
                        to_mode.intervals().len()
                    ),
                    "field": "toMode",
                    "reason": "incompatibleScaleSizes",
                    "fromMode": from_mode.as_str(),
                    "toMode": to_mode.as_str(),
                ));
            }
            Ok(NoteOp::ModeTransformClip {
                root_pitch_class,
                from_mode,
                to_mode,
                tie_policy: parse_tie_policy(object)?,
                duplicate_policy: parse_duplicate_policy(object)?,
                selection: parse_selection_filter(object, MODE_TRANSFORM_CLIP_KIND)?,
                clip_ids: parse_clip_ids(object)?,
            })
        }
        QUANTIZE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &QUANTIZE_CLIP_FIELDS,
                QUANTIZE_CLIP_KIND,
                "unknownQuantizeClipField",
            )?;
            let grid_path = format!("{QUANTIZE_CLIP_KIND}.{QUANTIZE_CLIP_GRID_FIELD}");
            let grid_ticks = read_u64_in(object, QUANTIZE_CLIP_KIND, QUANTIZE_CLIP_GRID_FIELD)?;
            if grid_ticks == 0 {
                return Err(
                    fault_json!(invalid_param, format!("`{grid_path}` 必须非零 (0 网格不是网格)"), "reason": "quantizeGridMustBeNonZero",
                        "field": grid_path,
                        "path": grid_path,
                        "stateChanged": false,),
                );
            }
            // ISS-MXT9SMEG-C4046A: cap gridTicks at MAX_TIMELINE_TICK so extreme values fail loudly instead of snapping everything to tick 0.
            if grid_ticks > yeban_model::project::MAX_TIMELINE_TICK {
                return Err(fault_json!(
                    out_of_range,
                    format!(
                        "`{grid_path}` 越界: {grid_ticks} 超过时间轴上限 {}",
                        yeban_model::project::MAX_TIMELINE_TICK
                    ),
                    "reason": "quantizeGridOutOfRange",
                    "field": grid_path,
                    "path": grid_path,
                    "value": grid_ticks,
                    "min": 1,
                    "max": yeban_model::project::MAX_TIMELINE_TICK,
                    "stateChanged": false,
                ));
            }
            let strength_path = format!("{QUANTIZE_CLIP_KIND}.{QUANTIZE_CLIP_STRENGTH_FIELD}");
            let strength = match read_optional_u64_in(
                object,
                QUANTIZE_CLIP_KIND,
                QUANTIZE_CLIP_STRENGTH_FIELD,
            )? {
                None => 1000u16,
                Some(value) if value <= 1000 => u16::try_from(value).unwrap_or(1000),
                Some(value) => {
                    return Err(
                        fault_json!(out_of_range, format!("`{strength_path}` 越界: {value} 不在 0..=1000"), "field": strength_path,
                            "path": strength_path,
                            "value": value,
                            "min": 0,
                            "max": 1000,
                            "stateChanged": false,),
                    );
                }
            };
            let swing_path = format!("{QUANTIZE_CLIP_KIND}.{QUANTIZE_CLIP_SWING_FIELD}");
            let swing = match read_optional_u64_in(
                object,
                QUANTIZE_CLIP_KIND,
                QUANTIZE_CLIP_SWING_FIELD,
            )? {
                None => 0u16,
                Some(value) if value <= 1000 => u16::try_from(value).unwrap_or(0),
                Some(value) => {
                    return Err(
                        fault_json!(out_of_range, format!("`{swing_path}` 越界: {value} 不在 0..=1000"), "field": swing_path,
                            "path": swing_path,
                            "value": value,
                            "min": 0,
                            "max": 1000,
                            "stateChanged": false,),
                    );
                }
            };
            Ok(NoteOp::QuantizeClip {
                grid_ticks,
                strength_permille: strength,
                swing_permille: swing,
                selection: parse_selection_filter(object, QUANTIZE_CLIP_KIND)?,
            })
        }
        INVERT_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &INVERT_CLIP_FIELDS,
                INVERT_CLIP_KIND,
                "unknownInvertClipField",
            )?;
            let axis_pitch =
                match read_optional_u64_in(object, INVERT_CLIP_KIND, INVERT_CLIP_AXIS_FIELD)? {
                    None => None,
                    Some(value) if value <= u64::from(MIDI_PITCH_MAX) => {
                        Some(u8::try_from(value).unwrap_or(MIDI_PITCH_MAX))
                    }
                    Some(value) => {
                        return Err(fault_json!(out_of_range, format!(
                            "`{INVERT_CLIP_AXIS_FIELD}` 越界: {value} 不在 0..={MIDI_PITCH_MAX}"
                        ), "field": INVERT_CLIP_AXIS_FIELD,
                            "value": value,
                            "min": 0,
                            "max": MIDI_PITCH_MAX,));
                    }
                };
            Ok(NoteOp::InvertClip {
                axis_pitch,
                selection: parse_selection_filter(object, INVERT_CLIP_KIND)?,
            })
        }
        RETROGRADE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &RETROGRADE_CLIP_FIELDS,
                RETROGRADE_CLIP_KIND,
                "unknownRetrogradeClipField",
            )?;
            Ok(NoteOp::RetrogradeClip {
                selection: parse_selection_filter(object, RETROGRADE_CLIP_KIND)?,
                clip_ids: parse_clip_ids(object)?,
            })
        }
        "splitNote" => {
            reject_unknown_keys(
                object,
                &["kind", "noteId", "splitTick"],
                "splitNote",
                "unknownSplitNoteField",
            )?;
            let note_id = read_id(object, "noteId")?;
            let split_tick = object
                .get("splitTick")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    Fault::invalid_param_msg("`splitTick` must be a non-negative integer")
                })?;
            Ok(NoteOp::SplitNote {
                note_id,
                split_tick,
            })
        }
        "mergeNotes" => {
            reject_unknown_keys(
                object,
                &["kind", "noteIds"],
                "mergeNotes",
                "unknownMergeNotesField",
            )?;
            let Some(Value::Array(items)) = object.get("noteIds") else {
                return Err(Fault::invalid_param_msg(
                    "`noteIds` must be an array of ULIDs",
                ));
            };
            let mut note_ids = Vec::with_capacity(items.len());
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(Fault::invalid_param_msg(
                        "`noteIds` entries must be strings",
                    ));
                };
                note_ids
                    .push(text.parse::<EntityId>().map_err(|_| {
                        Fault::invalid_param_msg(format!("invalid noteId: {text}"))
                    })?);
            }
            Ok(NoteOp::MergeNotes { note_ids })
        }
        HUMANIZE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &HUMANIZE_CLIP_FIELDS,
                HUMANIZE_CLIP_KIND,
                "unknownHumanizeClipField",
            )?;
            let model = match read_optional_string(object, HUMANIZE_CLIP_MODEL_FIELD)? {
                None => HumanizeModel::Uniform,
                Some(value) => HumanizeModel::parse(&value).ok_or_else(|| {
                    Fault::invalid_param_msg(format!(
                        "`model` 必须是 \"uniform\" 或 \"structured\", 实际收到 \"{value}\""
                    ))
                })?,
            };
            let ar_alpha_permille = read_optional_u16_bounded(
                object,
                HUMANIZE_CLIP_KIND,
                HUMANIZE_CLIP_AR_ALPHA_FIELD,
                0,
                humanize::MAX_AR_ALPHA_PERMILLE,
            )?;
            let hmm_stay_permille = read_optional_u16_bounded(
                object,
                HUMANIZE_CLIP_KIND,
                HUMANIZE_CLIP_HMM_STAY_FIELD,
                0,
                humanize::MAX_HMM_STAY_PERMILLE,
            )?;
            let hurst_permille = read_optional_u16_bounded(
                object,
                HUMANIZE_CLIP_KIND,
                HUMANIZE_CLIP_HURST_FIELD,
                humanize::MIN_HURST_PERMILLE,
                humanize::MAX_HURST_PERMILLE,
            )?;
            let fgn_weight_permille = read_optional_u16_bounded(
                object,
                HUMANIZE_CLIP_KIND,
                HUMANIZE_CLIP_FGN_WEIGHT_FIELD,
                0,
                humanize::MAX_FGN_WEIGHT_PERMILLE,
            )?;
            let time_jitter_ticks =
                read_optional_u64_in(object, HUMANIZE_CLIP_KIND, HUMANIZE_CLIP_TIME_FIELD)?
                    .unwrap_or(0);
            // ISS-MY6BUAJQ-C18AE3: reject timeJitterTicks beyond model MICRO_TIMING_MAX_ABS (240) instead of silent clamping.
            let max_time_jitter = u64::try_from(MICRO_TIMING_MAX_ABS).unwrap_or(240);
            if time_jitter_ticks > max_time_jitter {
                return Err(fault_json!(
                    out_of_range,
                    format!("`{HUMANIZE_CLIP_TIME_FIELD}` 越界: {time_jitter_ticks} 不在 0..={max_time_jitter}"),
                    "field": HUMANIZE_CLIP_TIME_FIELD,
                    "value": time_jitter_ticks,
                    "min": 0,
                    "max": max_time_jitter,
                ));
            }
            let timing_std_ticks =
                read_optional_u64_in(object, HUMANIZE_CLIP_KIND, HUMANIZE_CLIP_TIMING_STD_FIELD)?;
            let velocity_std =
                read_optional_u64_in(object, HUMANIZE_CLIP_KIND, HUMANIZE_CLIP_VELOCITY_STD_FIELD)?;
            // ISS-MXT1U8G0-2848DD: reject structured-only params when model == "uniform".
            if matches!(model, HumanizeModel::Uniform)
                && (timing_std_ticks.is_some()
                    || velocity_std.is_some()
                    || ar_alpha_permille.is_some()
                    || hmm_stay_permille.is_some()
                    || hurst_permille.is_some()
                    || fgn_weight_permille.is_some())
            {
                return Err(fault_json!(
                    invalid_param,
                    "humanizeClip 在 model = \"uniform\" 下不接受 structured 专属参数（timingStdTicks / velocityStd / arAlphaPermille / hmmStayPermille / hurstPermille / fgnWeightPermille）",
                    "reason": "humanizeStructuredParamsWithUniformModel",
                    "field": HUMANIZE_CLIP_MODEL_FIELD,
                    "hint": "如需使用高斯/AR/HMM/fGn 参数请显式传 model: \"structured\"，否则移除这些参数",
                ));
            }
            Ok(NoteOp::HumanizeClip {
                seed: read_u64(object, HUMANIZE_CLIP_SEED_FIELD)?,
                time_jitter_ticks,
                velocity_jitter: read_optional_u16_bounded(
                    object,
                    HUMANIZE_CLIP_KIND,
                    HUMANIZE_CLIP_VELOCITY_FIELD,
                    0,
                    u16::from(MIDI_VELOCITY_MAX),
                )?
                .map_or(0, |value| u8::try_from(value).unwrap_or(MIDI_VELOCITY_MAX)),
                model,
                timing_std_ticks,
                velocity_std,
                ar_alpha_permille,
                hmm_stay_permille,
                hurst_permille,
                fgn_weight_permille,
                selection: parse_selection_filter(object, HUMANIZE_CLIP_KIND)?,
            })
        }
        VELOCITY_SHAPE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &VELOCITY_SHAPE_CLIP_FIELDS,
                VELOCITY_SHAPE_CLIP_KIND,
                "unknownVelocityShapeClipField",
            )?;
            let defaults = VelocityShapeParams::default();
            let band = |field: &str, default: u8| -> Result<u8, Fault> {
                match read_optional_u64_in(object, VELOCITY_SHAPE_CLIP_KIND, field)? {
                    None => Ok(default),
                    Some(value) if value <= u64::from(MIDI_VELOCITY_MAX) => {
                        Ok(u8::try_from(value).unwrap_or(MIDI_VELOCITY_MAX))
                    }
                    Some(value) => Err(
                        fault_json!(out_of_range, format!("`{field}` 越界: {value} 不在 0..={MIDI_VELOCITY_MAX}"), "field": field,
                            "value": value,
                            "min": 0,
                            "max": MIDI_VELOCITY_MAX,),
                    ),
                }
            };
            let strength_permille = match read_optional_u64_in(
                object,
                VELOCITY_SHAPE_CLIP_KIND,
                VELOCITY_SHAPE_CLIP_STRENGTH_FIELD,
            )? {
                None => 1000u16,
                Some(value) if value <= 1000 => u16::try_from(value).unwrap_or(1000),
                Some(value) => {
                    return Err(fault_json!(out_of_range, format!(
                                "`{}` 越界: {value} 不在 0..=1000",
                                VELOCITY_SHAPE_CLIP_STRENGTH_FIELD
                            ), "field": VELOCITY_SHAPE_CLIP_STRENGTH_FIELD,
                                "value": value,
                                "min": 0,
                                "max": 1000,));
                }
            };
            let jitter = match read_optional_u64_in(
                object,
                VELOCITY_SHAPE_CLIP_KIND,
                VELOCITY_SHAPE_CLIP_JITTER_FIELD,
            )? {
                None => defaults.jitter,
                Some(value) if value <= u64::from(yeban_model::clip_ops::MAX_SHAPE_JITTER) => {
                    u8::try_from(value).unwrap_or(yeban_model::clip_ops::MAX_SHAPE_JITTER)
                }
                Some(value) => {
                    return Err(fault_json!(out_of_range, format!(
                            "`{}` 越界: {value} 不在 0..={}",
                            VELOCITY_SHAPE_CLIP_JITTER_FIELD,
                            yeban_model::clip_ops::MAX_SHAPE_JITTER
                        ), "field": VELOCITY_SHAPE_CLIP_JITTER_FIELD,
                            "value": value,
                            "min": 0,
                            "max": yeban_model::clip_ops::MAX_SHAPE_JITTER,));
                }
            };
            let params = VelocityShapeParams {
                comfort_min: band(VELOCITY_SHAPE_CLIP_COMFORT_MIN_FIELD, defaults.comfort_min)?,
                comfort_max: band(VELOCITY_SHAPE_CLIP_COMFORT_MAX_FIELD, defaults.comfort_max)?,
                accent_min: band(VELOCITY_SHAPE_CLIP_ACCENT_MIN_FIELD, defaults.accent_min)?,
                ghost_min: band(VELOCITY_SHAPE_CLIP_GHOST_MIN_FIELD, defaults.ghost_min)?,
                ghost_max: band(VELOCITY_SHAPE_CLIP_GHOST_MAX_FIELD, defaults.ghost_max)?,
                strength_permille,
                jitter,
            };
            params
                .validate()
                .map_err(|message| Fault::invalid_param_msg(message.to_owned()))?;
            Ok(NoteOp::VelocityShapeClip {
                seed: read_u64(object, VELOCITY_SHAPE_CLIP_SEED_FIELD)?,
                comfort_min: params.comfort_min,
                comfort_max: params.comfort_max,
                accent_min: params.accent_min,
                ghost_min: params.ghost_min,
                ghost_max: params.ghost_max,
                strength_permille: params.strength_permille,
                jitter: params.jitter,
                selection: parse_selection_filter(object, VELOCITY_SHAPE_CLIP_KIND)?,
            })
        }
        CHORD_STAGGER_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &CHORD_STAGGER_CLIP_FIELDS,
                CHORD_STAGGER_CLIP_KIND,
                "unknownChordStaggerClipField",
            )?;
            let stagger_ticks = read_u64(object, CHORD_STAGGER_CLIP_STAGGER_FIELD)?;
            if !(1..=yeban_model::clip_ops::MAX_STAGGER_TICKS).contains(&stagger_ticks) {
                return Err(fault_json!(out_of_range, format!(
                        "`{}` 越界: {stagger_ticks} 不在 1..={}",
                        CHORD_STAGGER_CLIP_STAGGER_FIELD,
                        yeban_model::clip_ops::MAX_STAGGER_TICKS
                    ), "field": CHORD_STAGGER_CLIP_STAGGER_FIELD,
                        "value": stagger_ticks,
                        "min": 1,
                        "max": yeban_model::clip_ops::MAX_STAGGER_TICKS,));
            }
            let direction = match read_optional_string(object, CHORD_STAGGER_CLIP_DIRECTION_FIELD)?
            {
                None => StaggerDirection::Up,
                Some(value) => StaggerDirection::parse(&value).ok_or_else(|| {
                    Fault::invalid_param_msg(format!(
                        "`direction` 必须是 \"up\" 或 \"down\", 实际收到 \"{value}\""
                    ))
                })?,
            };
            let jitter_ticks = match read_optional_u64_in(
                object,
                CHORD_STAGGER_CLIP_KIND,
                CHORD_STAGGER_CLIP_JITTER_FIELD,
            )? {
                None => 0,
                Some(value) if value <= MICRO_TIMING_MAX_ABS as u64 => value,
                Some(value) => {
                    return Err(fault_json!(out_of_range, format!(
                            "`{}` 越界: {value} 不在 0..={MICRO_TIMING_MAX_ABS}",
                            CHORD_STAGGER_CLIP_JITTER_FIELD
                        ), "field": CHORD_STAGGER_CLIP_JITTER_FIELD,
                            "value": value,
                            "min": 0,
                            "max": MICRO_TIMING_MAX_ABS,));
                }
            };
            let params = ChordStaggerParams {
                stagger_ticks,
                direction,
                jitter_ticks,
            };
            params
                .validate()
                .map_err(|message| Fault::invalid_param_msg(message.to_owned()))?;
            Ok(NoteOp::ChordStaggerClip {
                seed: read_u64(object, CHORD_STAGGER_CLIP_SEED_FIELD)?,
                stagger_ticks: params.stagger_ticks,
                direction: params.direction,
                jitter_ticks: params.jitter_ticks,
            })
        }
        DUPLICATE_CLIP_KIND => {
            reject_unknown_keys(
                object,
                &DUPLICATE_CLIP_FIELDS,
                DUPLICATE_CLIP_KIND,
                "unknownDuplicateClipField",
            )?;
            let clip_id = read_optional_id(object, DUPLICATE_CLIP_SOURCE_FIELD)?;
            let new_clip_id = read_optional_id(object, DUPLICATE_CLIP_NEW_ID_FIELD)?;
            let name = match object.get(DUPLICATE_CLIP_NAME_FIELD) {
                None | Some(Value::Null) => None,
                Some(value) => Some(read_non_empty_string(
                    DUPLICATE_CLIP_KIND,
                    value,
                    DUPLICATE_CLIP_NAME_FIELD,
                    "duplicateClipNameMustBeNonEmptyString",
                )?),
            };
            let name = match name {
                Some(name) => Some(validate_display_name(
                    name,
                    DUPLICATE_CLIP_NAME_FIELD,
                    "clip name",
                )?),
                None => None,
            };
            if let Some(name) = &name {
                reject_name_too_long(name, DUPLICATE_CLIP_NAME_FIELD, "clip name")?;
            }
            let track_id = read_optional_id(object, DUPLICATE_CLIP_TRACK_FIELD)?;
            let start_tick =
                read_optional_u64_in(object, DUPLICATE_CLIP_KIND, DUPLICATE_CLIP_START_FIELD)?;
            let duration_ticks =
                read_optional_u64_in(object, DUPLICATE_CLIP_KIND, DUPLICATE_CLIP_DURATION_FIELD)?;
            if track_id.is_some() != start_tick.is_some() {
                return Err(fault_json!(invalid_param, format!(
                        "`{DUPLICATE_CLIP_KIND}` 的摆放需要 `{DUPLICATE_CLIP_TRACK_FIELD}` 与 \
                         `{DUPLICATE_CLIP_START_FIELD}` **同时**给出 (只给一个无法摆放)"
                    ), "reason": "duplicateClipPlacementPairRequired",
                        "trackId": track_id.is_some(),
                        "startTick": start_tick.is_some(),));
            }
            if duration_ticks.is_some() && (track_id.is_none() || start_tick.is_none()) {
                return Err(fault_json!(invalid_param, format!(
                        "`{DUPLICATE_CLIP_KIND}` 的 `{DUPLICATE_CLIP_DURATION_FIELD}` 只在同时给出 \
                         `{DUPLICATE_CLIP_TRACK_FIELD}` 与 `{DUPLICATE_CLIP_START_FIELD}` 摆放时才有意义 \
                         (单给时长无法摆放, 不静默丢弃)"
                    ), "reason": "duplicateClipPlacementPairRequired",
                        "trackId": track_id.is_some(),
                        "startTick": start_tick.is_some(),
                        "durationTicks": true,));
            }
            Ok(NoteOp::DuplicateClip {
                clip_id,
                new_clip_id,
                name,
                track_id,
                start_tick,
                duration_ticks,
            })
        }
        "velocity" => {
            reject_unknown_keys(
                object,
                &["kind", "noteId", "velocity", "clipId"],
                "velocity",
                "unknownVelocityField",
            )?;
            Ok(NoteOp::Velocity {
                note_id: read_id(object, "noteId")?,
                velocity: read_range(object, "velocity", 0, MIDI_VELOCITY_MAX)?,
                clip_id: read_optional_id(object, "clipId")?,
            })
        }
        SET_NOTE_TIMING_KIND => {
            reject_set_note_timing_fields(object)?;
            Ok(NoteOp::SetTiming {
                note_id: read_id(object, SET_NOTE_TIMING_NOTE_FIELD)?,
                start_tick: read_required_u64(object, SET_NOTE_TIMING_START_FIELD)?,
                duration_ticks: read_required_u64(object, SET_NOTE_TIMING_DURATION_FIELD)?,
            })
        }
        SET_NOTE_EXPRESSION_KIND => {
            reject_set_note_expression_fields(object)?;
            Ok(NoteOp::SetNoteExpression {
                note_id: read_id(object, SET_NOTE_EXPRESSION_NOTE_FIELD)?,
                new_probability: read_required_nullable(
                    object,
                    SET_NOTE_EXPRESSION_PROBABILITY_FIELD,
                    read_probability,
                )?,
                new_ratchet: read_required_nullable(
                    object,
                    SET_NOTE_EXPRESSION_RATCHET_FIELD,
                    read_ratchet,
                )?,
                new_micro_timing_ticks: read_required_nullable(
                    object,
                    SET_NOTE_EXPRESSION_MICRO_TIMING_FIELD,
                    read_micro_timing,
                )?,
            })
        }
        SET_NOTE_PITCH_SHAPE_KIND => {
            reject_set_note_pitch_shape_fields(object)?;
            Ok(NoteOp::SetNotePitchShape {
                note_id: read_id(object, SET_NOTE_PITCH_SHAPE_NOTE_FIELD)?,
                new_bend: read_required_pitch_bend_curve(
                    object,
                    SET_NOTE_PITCH_SHAPE_NEW_BEND_FIELD,
                )?,
                new_slide: read_required_nullable_slide(
                    object,
                    SET_NOTE_PITCH_SHAPE_NEW_SLIDE_FIELD,
                )?,
            })
        }
        SET_PITCH_BEND_POINT_KIND => {
            reject_unknown_keys(
                object,
                &SET_PITCH_BEND_POINT_FIELDS,
                SET_PITCH_BEND_POINT_KIND,
                "unknownSetPitchBendPointField",
            )?;
            Ok(NoteOp::SetNotePitchBendPoint {
                note_id: read_id(object, SET_PITCH_BEND_POINT_NOTE_FIELD)?,
                tick: read_required_u64(object, SET_PITCH_BEND_POINT_TICK_FIELD)?,
                cents: read_required_pitch_bend_cents(object, SET_PITCH_BEND_POINT_CENTS_FIELD)?,
            })
        }
        SET_NOTE_DETUNE_KIND => {
            reject_unknown_keys(
                object,
                &SET_NOTE_DETUNE_FIELDS,
                SET_NOTE_DETUNE_KIND,
                "unknownSetNoteDetuneField",
            )?;
            Ok(NoteOp::SetNoteDetune {
                note_id: read_id(object, SET_NOTE_DETUNE_NOTE_FIELD)?,
                detune_cents: read_required_detune_cents(object, SET_NOTE_DETUNE_CENTS_FIELD)?,
            })
        }
        SET_PARAM_KIND => {
            reject_unknown_keys(
                object,
                &SET_PARAM_FIELDS,
                SET_PARAM_KIND,
                "unknownSetParamField",
            )?;
            let (value, delta) = parse_set_param_amount(object)?;
            Ok(NoteOp::SetParam {
                lane: parse_static_lane(object)?,
                value,
                delta,
                track_id: read_optional_id(object, SET_PARAM_TRACK_FIELD)?,
            })
        }
        SET_TRACK_MUTE_KIND => {
            let value = parse_track_flag_value(
                object,
                index,
                SET_TRACK_MUTE_KIND,
                TRACK_FLAG_MUTE_ALIAS_FIELD,
            )?;
            Ok(NoteOp::SetTrackFlag {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                flag: TrackFlag::Mute,
                value,
            })
        }
        SET_TRACK_SOLO_KIND => {
            let value = parse_track_flag_value(
                object,
                index,
                SET_TRACK_SOLO_KIND,
                TRACK_FLAG_SOLO_ALIAS_FIELD,
            )?;
            Ok(NoteOp::SetTrackFlag {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                flag: TrackFlag::Solo,
                value,
            })
        }
        SET_TRACK_POLARITY_KIND => {
            let value = parse_track_flag_value(
                object,
                index,
                SET_TRACK_POLARITY_KIND,
                TRACK_FLAG_POLARITY_ALIAS_FIELD,
            )?;
            Ok(NoteOp::SetTrackFlag {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                flag: TrackFlag::Polarity,
                value,
            })
        }
        SET_TRACK_DELAY_KIND => {
            reject_unknown_keys(
                object,
                &SET_TRACK_DELAY_FIELDS,
                SET_TRACK_DELAY_KIND,
                "unknownSetTrackDelayField",
            )?;
            let delay_samples = if object.contains_key(SET_TRACK_DELAY_SAMPLES_FIELD) {
                Some(read_phase_align_samples(
                    object,
                    SET_TRACK_DELAY_SAMPLES_FIELD,
                )?)
            } else {
                None
            };
            let delay_ms = read_optional_finite_f64(object, SET_TRACK_DELAY_MS_FIELD)?;
            let (delay_samples, delay_ms) = match (delay_samples, delay_ms) {
                (Some(_), Some(_)) => {
                    return Err(
                        fault_json!(invalid_param, "`delaySamples` 与 `delayMs` 只能给一个（两个单位二选一）".to_owned(), "field": SET_TRACK_DELAY_KIND,
                            "reason": "delayUnitAmbiguous",
                            "unitFields": [SET_TRACK_DELAY_SAMPLES_FIELD, SET_TRACK_DELAY_MS_FIELD],),
                    );
                }
                (None, None) => {
                    return Err(
                        fault_json!(invalid_param, "`delaySamples` 与 `delayMs` 必须给一个（两个单位二选一）".to_owned(), "field": SET_TRACK_DELAY_KIND,
                            "reason": "delayUnitRequired",
                            "unitFields": [SET_TRACK_DELAY_SAMPLES_FIELD, SET_TRACK_DELAY_MS_FIELD],),
                    );
                }
                pair => pair,
            };
            Ok(NoteOp::SetTrackDelay {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                delay_samples,
                delay_ms,
            })
        }
        SET_TRACK_TUNE_KIND => {
            reject_unknown_keys(
                object,
                &SET_TRACK_TUNE_FIELDS,
                SET_TRACK_TUNE_KIND,
                "unknownSetTrackTuneField",
            )?;
            Ok(NoteOp::SetTrackTune {
                track_id: read_optional_id(object, TRACK_FLAG_TRACK_FIELD)?,
                old_tune_cents: 0.0,
                new_tune_cents: read_required_finite_f64(object, SET_TRACK_TUNE_CENTS_FIELD)?,
            })
        }
        SET_TEMPO_KIND => {
            reject_unknown_keys(
                object,
                &SET_TEMPO_FIELDS,
                SET_TEMPO_KIND,
                "unknownSetTempoField",
            )?;
            Ok(NoteOp::SetTempo {
                old_bpm: 0.0,
                new_bpm: read_required_finite_f64(object, SET_TEMPO_BPM_FIELD)?,
            })
        }
        SET_CLIP_PLACEMENT_DURATION_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_DURATION_FIELDS,
                SET_CLIP_PLACEMENT_DURATION_KIND,
                "unknownSetClipPlacementDurationField",
            )?;
            Ok(NoteOp::SetClipPlacementDuration {
                track_id: read_id(object, SET_CLIP_PLACEMENT_DURATION_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_DURATION_PLACEMENT_FIELD)?,
                old_duration_ticks: 0,
                new_duration_ticks: read_required_u64(
                    object,
                    SET_CLIP_PLACEMENT_DURATION_DURATION_FIELD,
                )?,
            })
        }
        SET_CLIP_PLACEMENT_OFFSET_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_OFFSET_FIELDS,
                SET_CLIP_PLACEMENT_OFFSET_KIND,
                "unknownSetClipPlacementOffsetField",
            )?;
            Ok(NoteOp::SetClipPlacementOffset {
                track_id: read_id(object, SET_CLIP_PLACEMENT_OFFSET_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_OFFSET_PLACEMENT_FIELD)?,
                old_offset_samples: 0,
                new_offset_samples: read_phase_align_samples(
                    object,
                    SET_CLIP_PLACEMENT_OFFSET_OFFSET_FIELD,
                )?,
            })
        }
        SET_CLIP_PLACEMENT_FADE_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_FADE_FIELDS,
                SET_CLIP_PLACEMENT_FADE_KIND,
                "unknownSetClipPlacementFadeField",
            )?;
            let new_fade_in_ticks = read_optional_nullable_u64(object, FADE_IN_TICKS_FIELD)?;
            let new_fade_out_ticks = read_optional_nullable_u64(object, FADE_OUT_TICKS_FIELD)?;
            if new_fade_in_ticks.is_none() && new_fade_out_ticks.is_none() {
                return Err(fault_json!(invalid_param,
                    "setClipPlacementFade 至少要给 fadeInTicks / fadeOutTicks 之一（省略 = 保留该侧现值，null = 清除该侧淡化，两侧都省略是空操作）",
                    "reason": "clipPlacementFadeNoFields",
                    "field": SET_CLIP_PLACEMENT_FADE_KIND,
                    "hint": "只调一侧时只给该侧键即可，另一侧自动保留；要清除一侧显式给 null（响应 warnings 会披露被清除侧与计数）"));
            }
            Ok(NoteOp::SetClipPlacementFade {
                track_id: read_id(object, SET_CLIP_PLACEMENT_FADE_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_FADE_PLACEMENT_FIELD)?,
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks,
                new_fade_out_ticks,
            })
        }
        SET_CLIP_PLACEMENT_CUE_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_CUE_FIELDS,
                SET_CLIP_PLACEMENT_CUE_KIND,
                "unknownSetClipPlacementCueField",
            )?;
            let parse_text = |field: &str| -> Result<Option<Option<String>>, Fault> {
                match object.get(field) {
                    None => Ok(None),
                    Some(Value::Null) => Ok(Some(None)),
                    Some(Value::String(text)) => Ok(Some(Some(text.clone()))),
                    Some(_) => Err(fault_json!(
                        invalid_param,
                        format!("setPlacementCue 的 `{field}` 必须是字符串或 null（null 清除该字段）"),
                        "reason": "clipPlacementCueFieldType",
                        "field": format!("ops[].{field}"),
                    )),
                }
            };
            let name = parse_text(SET_CLIP_PLACEMENT_CUE_NAME_FIELD)?;
            // 空串或纯空白不是清除（T-FIX-2021010 / ISS-MYDAM99S-713A79）：trim 后为空一律拒绝，
            // 保留原始文本以免破坏既有 `" finale "` 等显式含空白的 cue 契约（t20270102_pending_merge_cue_name）。
            if matches!(&name, Some(Some(text)) if text.trim().is_empty()) {
                return Err(fault_json!(
                    invalid_param,
                    "setPlacementCue 的 `name` 不得为空字符串或纯空白；清除 cue 名显式给 null，保留现名省略该字段",
                    "reason": "placementCueNameMustBeNonEmpty",
                    "field": format!("ops[].{SET_CLIP_PLACEMENT_CUE_NAME_FIELD}"),
                    "stateChanged": false,
                    "hint": "改名给非空字符串；清除名称给 null（回执披露旧值→清除，回读该字段缺省）；不要用空字符串表示清除",
                ));
            }
            let number = parse_text(SET_CLIP_PLACEMENT_CUE_NUMBER_FIELD)?;
            let notes = parse_text(SET_CLIP_PLACEMENT_CUE_NOTES_FIELD)?;
            let standby = read_optional_bool(object, SET_CLIP_PLACEMENT_CUE_STANDBY_FIELD)?;
            let overwrite = read_optional_bool(object, SET_CLIP_PLACEMENT_CUE_OVERWRITE_FIELD)?
                .unwrap_or(false);
            if name.is_none() && number.is_none() && notes.is_none() && standby.is_none() {
                return Err(fault_json!(
                    invalid_param,
                    "setPlacementCue 至少要给 name / number / notes / standby 之一",
                    "reason": "clipPlacementCueNoFields",
                    "field": SET_CLIP_PLACEMENT_CUE_KIND,
                    "hint": "只改一个字段就只给该字段；清除文本字段显式给 null",
                ));
            }
            Ok(NoteOp::SetClipPlacementCue {
                track_id: read_id(object, SET_CLIP_PLACEMENT_CUE_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_CUE_PLACEMENT_FIELD)?,
                name,
                number,
                notes,
                standby,
                overwrite,
            })
        }
        SET_TRACK_COLOR_KIND => {
            reject_set_track_color_fields(object)?;
            Ok(NoteOp::SetTrackColor {
                track_id: read_id(object, SET_TRACK_COLOR_TRACK_FIELD)?,
                old_color: None,
                new_color: match object.get(SET_TRACK_COLOR_COLOR_FIELD) {
                    None => {
                        return Err(missing(
                            SET_TRACK_COLOR_COLOR_FIELD,
                            "非空字符串或 null（null 表示清除、回退品牌分支 `#2C3A63`）",
                        ));
                    }
                    Some(Value::Null) => None,
                    Some(value) => Some(read_hex_color(
                        SET_TRACK_COLOR_KIND,
                        value,
                        SET_TRACK_COLOR_COLOR_FIELD,
                        "trackColorMustBeHexColor",
                    )?),
                },
            })
        }
        SET_TRACK_SAMPLER_KIND => {
            reject_unknown_keys(
                object,
                &SET_TRACK_SAMPLER_FIELDS,
                SET_TRACK_SAMPLER_KIND,
                "unknownSetTrackSamplerField",
            )?;
            Ok(NoteOp::SetTrackSampler {
                track_id: read_optional_id(object, SET_TRACK_SAMPLER_TRACK_FIELD)?,
                old_sampler: None,
                new_sampler: match object.get(SET_TRACK_SAMPLER_SAMPLER_FIELD) {
                    None => {
                        return Err(missing(
                            SET_TRACK_SAMPLER_SAMPLER_FIELD,
                            "非空字符串、{path, noteOctaveOverride?} 对象或 null（null 表示解绑、这条轨回到不用采样器）",
                        ));
                    }
                    Some(value) => read_sampler_binding(value)?,
                },
            })
        }
        SET_CLIP_PLACEMENT_MUTED_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_MUTED_FIELDS,
                SET_CLIP_PLACEMENT_MUTED_KIND,
                "unknownSetClipPlacementMutedField",
            )?;
            Ok(NoteOp::SetClipPlacementMuted {
                track_id: read_id(object, SET_CLIP_PLACEMENT_MUTED_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_MUTED_PLACEMENT_FIELD)?,
                old_muted: false,
                new_muted: read_required_bool(object, SET_CLIP_PLACEMENT_MUTED_MUTED_FIELD)?,
            })
        }
        SET_CLIP_PLACEMENT_SOLO_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_PLACEMENT_SOLO_FIELDS,
                SET_CLIP_PLACEMENT_SOLO_KIND,
                "unknownSetClipPlacementSoloField",
            )?;
            Ok(NoteOp::SetClipPlacementSolo {
                track_id: read_id(object, SET_CLIP_PLACEMENT_SOLO_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_SOLO_PLACEMENT_FIELD)?,
                old_solo: false,
                new_solo: read_required_bool(object, SET_CLIP_PLACEMENT_SOLO_SOLO_FIELD)?,
            })
        }
        SET_CLIP_PLACEMENT_LOOP_KIND => {
            reject_set_clip_placement_loop_fields(object)?;
            Ok(NoteOp::SetClipPlacementLoop {
                track_id: read_id(object, SET_CLIP_PLACEMENT_LOOP_TRACK_FIELD)?,
                placement_id: read_id(object, SET_CLIP_PLACEMENT_LOOP_PLACEMENT_FIELD)?,
                old_loop_config: LoopConfig::default(),
                new_loop_config: LoopConfig {
                    enabled: read_required_bool(object, LOOP_ENABLED_FIELD)?,
                    start_tick: read_required_u64(object, LOOP_START_TICK_FIELD)?,
                    end_tick: read_required_u64(object, LOOP_END_TICK_FIELD)?,
                },
            })
        }
        SET_DEVICE_BYPASSED_KIND => {
            reject_unknown_keys(
                object,
                &SET_DEVICE_BYPASSED_FIELDS,
                SET_DEVICE_BYPASSED_KIND,
                "unknownSetDeviceBypassedField",
            )?;
            Ok(NoteOp::SetDeviceBypassed {
                track_id: read_id(object, DEVICE_TRACK_FIELD)?,
                device_id: read_id(object, DEVICE_ID_FIELD)?,
                old_bypassed: false,
                new_bypassed: read_required_bool(object, SET_DEVICE_BYPASSED_BYPASSED_FIELD)?,
            })
        }
        SET_DEVICE_NAME_KIND => {
            reject_unknown_keys(
                object,
                &SET_DEVICE_NAME_FIELDS,
                SET_DEVICE_NAME_KIND,
                "unknownSetDeviceNameField",
            )?;
            let new_name = validate_display_name(
                read_required_string(object, SET_DEVICE_NAME_NAME_FIELD)?,
                SET_DEVICE_NAME_NAME_FIELD,
                "device name",
            )?;
            reject_name_too_long(&new_name, SET_DEVICE_NAME_NAME_FIELD, "device name")?;
            Ok(NoteOp::SetDeviceName {
                track_id: read_id(object, DEVICE_TRACK_FIELD)?,
                device_id: read_id(object, DEVICE_ID_FIELD)?,
                old_name: String::new(),
                new_name,
            })
        }
        SET_CLIP_NAME_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_NAME_FIELDS,
                SET_CLIP_NAME_KIND,
                "unknownSetClipNameField",
            )?;
            let new_name = validate_display_name(
                read_required_string(object, SET_CLIP_NAME_NAME_FIELD)?,
                SET_CLIP_NAME_NAME_FIELD,
                "clip name",
            )?;
            reject_name_too_long(&new_name, SET_CLIP_NAME_NAME_FIELD, "clip name")?;
            Ok(NoteOp::SetClipName {
                clip_id: read_id(object, SET_CLIP_NAME_CLIP_FIELD)?,
                old_name: String::new(),
                new_name,
            })
        }
        SET_CLIP_GAIN_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_GAIN_FIELDS,
                SET_CLIP_GAIN_KIND,
                "unknownSetClipGainField",
            )?;
            let new_gain_db = read_bounded_f32(
                object,
                SET_CLIP_GAIN_GAIN_FIELD,
                f64::from(yeban_model::project::CLIP_GAIN_MIN_DB),
                f64::from(yeban_model::project::CLIP_GAIN_MAX_DB),
                "gainOutOfRange",
            )?;
            Ok(NoteOp::SetClipGain {
                clip_id: read_id(object, SET_CLIP_GAIN_CLIP_FIELD)?,
                old_gain_db: 0.0,
                new_gain_db,
            })
        }
        SET_CLIP_AUDIO_EXTRAS_KIND => {
            reject_unknown_keys(
                object,
                &SET_CLIP_AUDIO_EXTRAS_FIELDS,
                SET_CLIP_AUDIO_EXTRAS_KIND,
                "unknownSetClipAudioExtrasField",
            )?;
            let new_reverse = read_optional_bool(object, SET_CLIP_AUDIO_EXTRAS_REVERSE_FIELD)?;
            let new_pan = match object.get(SET_CLIP_AUDIO_EXTRAS_PAN_FIELD) {
                None => None,
                Some(v) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let n = v.as_f64().ok_or_else(|| {
                        Fault::invalid_param_msg(format!(
                            "`{SET_CLIP_AUDIO_EXTRAS_PAN_FIELD}` 必须是数字, 实际收到 {v}"
                        ))
                    })? as f32;
                    if !n.is_finite() || !(-1.0..=1.0).contains(&n) {
                        return Err(Fault::out_of_range(
                            format!(
                                "`{SET_CLIP_AUDIO_EXTRAS_PAN_FIELD}` must be finite and within -1.0..=1.0, got {n}"
                            ),
                            serde_json::json!({
                                "field": SET_CLIP_AUDIO_EXTRAS_PAN_FIELD,
                                "value": n,
                                "min": -1.0,
                                "max": 1.0,
                                "reason": "panOutOfRange",
                            }),
                        ));
                    }
                    Some(n)
                }
            };
            let new_send_db = match object.get(SET_CLIP_AUDIO_EXTRAS_SEND_FIELD) {
                None => None,
                Some(v) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let n = v.as_f64().ok_or_else(|| {
                        Fault::invalid_param_msg(format!(
                            "`{SET_CLIP_AUDIO_EXTRAS_SEND_FIELD}` 必须是数字, 实际收到 {v}"
                        ))
                    })? as f32;
                    if !n.is_finite() || !(-60.0..=24.0).contains(&n) {
                        return Err(Fault::out_of_range(
                            format!(
                                "`{SET_CLIP_AUDIO_EXTRAS_SEND_FIELD}` must be finite and within -60.0..=24.0, got {n}"
                            ),
                            serde_json::json!({
                                "field": SET_CLIP_AUDIO_EXTRAS_SEND_FIELD,
                                "value": n,
                                "min": -60.0,
                                "max": 24.0,
                                "reason": "sendDbOutOfRange",
                            }),
                        ));
                    }
                    Some(n)
                }
            };
            let new_stretch_ratio = match object.get(SET_CLIP_AUDIO_EXTRAS_STRETCH_FIELD) {
                None => None,
                Some(v) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let n = v.as_f64().ok_or_else(|| {
                        Fault::invalid_param_msg(format!(
                            "`{}` must be a number, got {v}",
                            SET_CLIP_AUDIO_EXTRAS_STRETCH_FIELD
                        ))
                    })? as f32;
                    let min = yeban_model::music::AUDIO_CLIP_STRETCH_MIN;
                    let max = yeban_model::music::AUDIO_CLIP_STRETCH_MAX;
                    if !n.is_finite() || !(min..=max).contains(&n) {
                        return Err(fault_json!(
                            invalid_param,
                            format!(
                                "`{}` must be a finite number in {min}..={max}, got {v}",
                                SET_CLIP_AUDIO_EXTRAS_STRETCH_FIELD
                            ),
                            "reason": "stretchRatioOutOfRange",
                            "field": SET_CLIP_AUDIO_EXTRAS_STRETCH_FIELD,
                            "received": v,
                            "min": min,
                            "max": max,
                        ));
                    }
                    Some(n)
                }
            };
            let new_pitch_shift_cents = match object.get(SET_CLIP_AUDIO_EXTRAS_PITCH_FIELD) {
                None => None,
                Some(v) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let n = v.as_f64().ok_or_else(|| {
                        Fault::invalid_param_msg(format!(
                            "`{}` must be a number, got {v}",
                            SET_CLIP_AUDIO_EXTRAS_PITCH_FIELD
                        ))
                    })? as f32;
                    let max = yeban_model::music::AUDIO_CLIP_PITCH_MAX_ABS_CENTS;
                    if !n.is_finite() || n.abs() > max {
                        return Err(fault_json!(
                            invalid_param,
                            format!(
                                "`{}` must be a finite number of cents in -{max}..={max}, got {v}",
                                SET_CLIP_AUDIO_EXTRAS_PITCH_FIELD
                            ),
                            "reason": "pitchShiftCentsOutOfRange",
                            "field": SET_CLIP_AUDIO_EXTRAS_PITCH_FIELD,
                            "received": v,
                            "min": -max,
                            "max": max,
                        ));
                    }
                    Some(n)
                }
            };
            Ok(NoteOp::SetClipAudioExtras {
                clip_id: read_id(object, SET_CLIP_AUDIO_EXTRAS_CLIP_FIELD)?,
                new_reverse,
                new_pan,
                new_send_db,
                new_stretch_ratio,
                new_pitch_shift_cents,
            })
        }
        SET_DEVICE_IR_ASSET_KIND => {
            reject_unknown_keys(
                object,
                &SET_DEVICE_IR_ASSET_FIELDS,
                SET_DEVICE_IR_ASSET_KIND,
                "unknownSetDeviceIrAssetField",
            )?;
            let new_ir_asset = match object.get(SET_DEVICE_IR_ASSET_FIELD) {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(s)) => Some(s.clone()),
                Some(v) => {
                    return Err(Fault::invalid_param_msg(format!(
                        "`{SET_DEVICE_IR_ASSET_FIELD}` 必须是字符串或 null, 实际收到 {v}"
                    )));
                }
            };
            Ok(NoteOp::SetDeviceIrAsset {
                track_id: read_id(object, DEVICE_TRACK_FIELD)?,
                device_id: read_id(object, DEVICE_ID_FIELD)?,
                new_ir_asset,
            })
        }
        SET_TRACK_NAME_KIND => {
            reject_unknown_keys(
                object,
                &SET_TRACK_NAME_FIELDS,
                SET_TRACK_NAME_KIND,
                "unknownSetTrackNameField",
            )?;
            let new_name = validate_display_name(
                read_required_string(object, SET_TRACK_NAME_NAME_FIELD)?,
                SET_TRACK_NAME_NAME_FIELD,
                "track name",
            )?;
            reject_name_too_long(&new_name, SET_TRACK_NAME_NAME_FIELD, "track name")?;
            Ok(NoteOp::SetTrackName {
                track_id: read_id(object, SET_TRACK_NAME_TRACK_FIELD)?,
                old_name: String::new(),
                new_name,
            })
        }
        SET_AUTHOR_KIND => {
            reject_unknown_keys(
                object,
                &SET_AUTHOR_FIELDS,
                SET_AUTHOR_KIND,
                "unknownSetAuthorField",
            )?;
            let (new_author, nfc_normalized_from_codepoints) = validate_title_like(
                read_required_string(object, SET_AUTHOR_AUTHOR_FIELD)?,
                SET_AUTHOR_AUTHOR_FIELD,
                "author",
            )?;
            Ok(NoteOp::SetAuthor {
                old_author: String::new(),
                new_author,
                nfc_normalized_from_codepoints,
            })
        }
        SET_TITLE_KIND => {
            reject_unknown_keys(
                object,
                &SET_TITLE_FIELDS,
                SET_TITLE_KIND,
                "unknownSetTitleField",
            )?;
            let (new_title, nfc_normalized_from_codepoints) = validate_title_like(
                read_required_string(object, SET_TITLE_TITLE_FIELD)?,
                SET_TITLE_TITLE_FIELD,
                "title",
            )?;
            Ok(NoteOp::SetTitle {
                old_title: String::new(),
                new_title,
                nfc_normalized_from_codepoints,
            })
        }
        SET_LYRICS_KIND => {
            reject_set_lyrics_fields(object)?;
            match (
                object.get(SET_LYRICS_LINES_FIELD),
                object.get(SET_LYRICS_LRC_FIELD),
            ) {
                (Some(_), Some(_)) => Err(fault_json!(invalid_param, format!(
                        "`{SET_LYRICS_LINES_FIELD}` 与 `{SET_LYRICS_LRC_FIELD}` 必须**恰好给一个**（两个都给了）"
                    ), "reason": "lyricsFormAmbiguous")),
                (None, None) => Err(fault_json!(invalid_param, format!(
                        "`{SET_LYRICS_LINES_FIELD}` 与 `{SET_LYRICS_LRC_FIELD}` 必须**恰好给一个**（两个都没给）"
                    ), "reason": "lyricsFormRequired")),
                (Some(lines), None) => Ok(NoteOp::SetLyrics {
                    old_lines: Vec::new(),
                    new_lines: parse_lyric_lines(lines)?,
                    lrc_text: None,
                }),
                (None, Some(_)) => Ok(NoteOp::SetLyrics {
                    old_lines: Vec::new(),
                    new_lines: Vec::new(),
                    lrc_text: Some(read_required_string(object, SET_LYRICS_LRC_FIELD)?),
                }),
            }
        }
        SET_TIME_SIGNATURE_KIND => {
            reject_set_time_signature_fields(object)?;
            let value = object.get(SET_TIME_SIGNATURE_FIELD).ok_or_else(|| {
                missing(
                    SET_TIME_SIGNATURE_FIELD,
                    "\"N/D\" 文本 (例: \"3/4\"、\"6/8\") 或对象 {\"numerator\":3,\"denominator\":4}",
                )
            })?;
            Ok(NoteOp::SetTimeSignature {
                old_time_signature: TimeSignature::default(),
                new_time_signature: parse_time_signature(Some(value))?,
            })
        }
        SET_KEY_SIGNATURE_KIND => {
            reject_set_key_signature_fields(object)?;
            let value = object.get(SET_KEY_SIGNATURE_FIELD).ok_or_else(|| {
                missing(
                    SET_KEY_SIGNATURE_FIELD,
                    "调号对象 ({\"sharpsFlats\": -7..=7, \"isMinor\": bool}) 或 null",
                )
            })?;
            Ok(NoteOp::SetKeySignature {
                old_key_signature: None,
                new_key_signature: parse_key_signature(value)?,
            })
        }
        SET_TEMPO_POINT_KIND => {
            reject_set_tempo_point_fields(object)?;
            let tick = read_required_u64_at_least_one(object, SET_TEMPO_POINT_TICK_FIELD)?;
            let new_bpm = match object.get(SET_TEMPO_POINT_BPM_FIELD) {
                None => {
                    return Err(missing(
                        SET_TEMPO_POINT_BPM_FIELD,
                        "数字 (20.0..=999.0) 或 null（null = 删除该速度映射点）",
                    ));
                }
                Some(Value::Null) => None,
                Some(_) => {
                    let bpm = read_required_finite_f64(object, SET_TEMPO_POINT_BPM_FIELD)?;
                    if !(yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM)
                        .contains(&bpm)
                    {
                        return Err(fault_json!(invalid_param, format!(
                                "速度映射点必须在 {}..={} BPM, 实际收到 {bpm}",
                                yeban_model::project::MIN_BPM,
                                yeban_model::project::MAX_BPM
                            ), "reason": "bpmOutOfRange",
                                "received": bpm,
                                "min": yeban_model::project::MIN_BPM,
                                "max": yeban_model::project::MAX_BPM,));
                    }
                    Some(bpm)
                }
            };
            Ok(NoteOp::SetTempoPoint {
                tick,
                old_bpm: None,
                new_bpm,
            })
        }
        SET_TIME_SIGNATURE_POINT_KIND => {
            reject_unknown_keys(
                object,
                &SET_TIME_SIGNATURE_POINT_FIELDS,
                SET_TIME_SIGNATURE_POINT_KIND,
                "unknownSetTimeSignaturePointField",
            )?;
            let tick = read_required_u64_at_least_one(object, SET_TIME_SIGNATURE_POINT_TICK_FIELD)?;
            let value = object
                .get(SET_TIME_SIGNATURE_POINT_TS_FIELD)
                .ok_or_else(|| {
                    missing(
                        SET_TIME_SIGNATURE_POINT_TS_FIELD,
                        "\"N/D\" 文本 (例: \"3/4\"、\"6/8\") 或对象 {\"numerator\":3,\"denominator\":4}，或 null（null = 删除该拍号映射点）",
                    )
                })?;
            let new_time_signature = if value.is_null() {
                None
            } else {
                Some(parse_time_signature(Some(value))?)
            };
            Ok(NoteOp::SetTimeSignaturePoint {
                tick,
                old_time_signature: None,
                new_time_signature,
            })
        }
        SET_TRANSPORT_CONFIG_KIND => {
            let (new_config, metronome_volume) = parse_transport_config(object)?;
            Ok(NoteOp::SetTransportConfig {
                new_config,
                metronome_volume,
            })
        }
        SET_AUTOMATION_LANE_KIND => {
            reject_unknown_keys(
                object,
                &SET_AUTOMATION_LANE_OP_FIELDS,
                SET_AUTOMATION_LANE_KIND,
                "unknownSetAutomationLaneField",
            )?;
            Ok(NoteOp::SetLane {
                edit: parse_lane_edit(object)?,
                track_id: read_optional_id(object, LANE_OP_TRACK_FIELD)?,
            })
        }
        REMOVE_AUTOMATION_POINT_KIND => {
            let (spec, address) = parse_point_removal(object)?;
            Ok(NoteOp::RemovePoint {
                spec,
                address,
                track_id: read_optional_id(object, LANE_OP_TRACK_FIELD)?,
            })
        }
        SET_ASSET_KIND => {
            reject_set_asset_fields(object)?;
            let asset_hash = AssetHash::parse(
                object
                    .get(REMOVE_ASSET_HASH_FIELD)
                    .and_then(Value::as_str)
                    .ok_or_else(|| missing(REMOVE_ASSET_HASH_FIELD, "SHA-256 十六进制"))?,
            )
            .map_err(|error| {
                fault_json!(invalid_param, format!("`{REMOVE_ASSET_HASH_FIELD}` 不是合法 SHA-256: {error}"), "field": REMOVE_ASSET_HASH_FIELD)
            })?;
            let license = match object.get(SET_ASSET_LICENSE_FIELD) {
                None => None,
                Some(value) => Some(read_non_empty_string(
                    SET_ASSET_KIND,
                    value,
                    SET_ASSET_LICENSE_FIELD,
                    "assetLicenseMustBeNonEmptyString",
                )?),
            };
            let original_path = match object.get(SET_ASSET_ORIGINAL_PATH_FIELD) {
                None => None,
                Some(value) => Some(read_non_empty_string(
                    SET_ASSET_KIND,
                    value,
                    SET_ASSET_ORIGINAL_PATH_FIELD,
                    "assetOriginalPathMustBeNonEmptyString",
                )?),
            };
            let patch = AssetPatch {
                license,
                original_path,
            };
            if patch.is_empty() {
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_ASSET_KIND}` 至少要给一个可改字段 \
                         (`{SET_ASSET_LICENSE_FIELD}` 或 `{SET_ASSET_ORIGINAL_PATH_FIELD}`)"
                    ), "reason": "assetPatchIsEmpty",
                        "mutableFields": [
                            SET_ASSET_LICENSE_FIELD,
                            SET_ASSET_ORIGINAL_PATH_FIELD,
                        ],
                        "hint": "`hash`/`byteLen`/`mediaKind` 是**内容身份或内容事实**, \
                                 ⛔ 不可改; 只想改许可就给 `license`",));
            }
            Ok(NoteOp::SetAsset { asset_hash, patch })
        }
        REMOVE_ASSET_KIND => {
            reject_remove_asset_fields(object)?;
            Ok(NoteOp::RemoveAsset {
                asset_hash: AssetHash::parse(
                    object
                        .get(REMOVE_ASSET_HASH_FIELD)
                        .and_then(Value::as_str)
                        .ok_or_else(|| missing(REMOVE_ASSET_HASH_FIELD, "SHA-256 十六进制"))?,
                )
                .map_err(|error| {
                    fault_json!(invalid_param, format!("`{REMOVE_ASSET_HASH_FIELD}` 不是合法 SHA-256: {error}"), "field": REMOVE_ASSET_HASH_FIELD)
                })?,
            })
        }
        REMOVE_CLIP_KIND => {
            reject_remove_clip_fields(object)?;
            Ok(NoteOp::RemoveClip)
        }
        REMOVE_TRACK_KIND => {
            reject_remove_track_fields(object)?;
            Ok(NoteOp::RemoveTrack {
                track_id: read_id(object, REMOVE_TRACK_FIELD)?,
            })
        }
        INSERT_DEVICE_KIND => {
            reject_insert_device_fields(object)?;
            let track_id = read_optional_id(object, DEVICE_TRACK_FIELD)?;
            let payload = object
                .get(DEVICE_PAYLOAD_FIELD)
                .and_then(Value::as_object)
                .ok_or_else(|| missing(DEVICE_PAYLOAD_FIELD, "对象"))?;
            let (device, derived_batch) = parse_device(
                payload,
                track_id.as_ref().unwrap_or(&EntityId::default()),
                index,
            )?;
            let slot_index = match object.get(DEVICE_SLOT_FIELD) {
                None => None,
                Some(_) => Some(read_usize(object, DEVICE_SLOT_FIELD)?),
            };
            Ok(NoteOp::InsertDevice {
                track_id,
                slot_index,
                device,
                derive_device_id_from_batch: derived_batch.then_some(index),
            })
        }
        REMOVE_DEVICE_KIND => {
            reject_remove_device_fields(object)?;
            Ok(NoteOp::RemoveDevice {
                track_id: read_optional_id(object, DEVICE_TRACK_FIELD)?,
                device_id: read_id(object, DEVICE_ID_FIELD)?,
            })
        }
        MOVE_DEVICE_KIND => {
            reject_move_device_fields(object)?;
            Ok(NoteOp::MoveDevice {
                track_id: read_id(object, DEVICE_TRACK_FIELD)?,
                from_slot: read_usize(object, "fromSlot")?,
                to_slot: read_usize(object, "toSlot")?,
            })
        }
        SET_ROUTING_GAIN_KIND => {
            reject_routing_gain_fields(object)?;
            Ok(NoteOp::SetRoutingGain {
                edge_id: read_id(object, SET_ROUTING_GAIN_EDGE_FIELD)?,
                gain_db: read_routing_gain(object)?,
            })
        }
        CONNECT_ROUTING_KIND => {
            reject_connect_routing_fields(object)?;
            let kind = read_required_routing_kind(object, CONNECT_EDGE_KIND_FIELD)?;
            let gain_db = match object.get(CONNECT_GAIN_FIELD) {
                None | Some(Value::Null) => None,
                Some(_) => Some(read_bounded_f32(
                    object,
                    CONNECT_GAIN_FIELD,
                    f64::from(yeban_model::automation::NOMINAL_GAIN_MIN_DB),
                    f64::from(yeban_model::automation::NOMINAL_GAIN_MAX_DB),
                    "gainOutOfRange",
                )?),
            };
            // ISS-MYCJ0MWB-39C244: reject gainDb on system routing edges consistently with setRoutingGain.
            if gain_db.is_some()
                && matches!(
                    kind,
                    yeban_model::RoutingKind::TrackToBus | yeban_model::RoutingKind::BusToMaster
                )
            {
                return Err(fault_json!(
                    invalid_param,
                    format!("路由边类型 {:?} 不支持 gainDb：系统路由边增益不会按预期进入渲染", kind),
                    "reason": "systemRoutingEdgeGainUnsupported",
                    "field": CONNECT_GAIN_FIELD,
                    "edgeKind": format!("{kind:?}"),
                    "hint": "请改轨道推子/声像或使用 SendToAux 发送边增益",
                ));
            }
            Ok(NoteOp::ConnectRouting {
                edge_id: read_id(object, CONNECT_EDGE_FIELD)?,
                source_node: read_id(object, CONNECT_SOURCE_FIELD)?,
                destination_node: read_id(object, CONNECT_DESTINATION_FIELD)?,
                kind,
                gain_db,
            })
        }
        DISCONNECT_ROUTING_KIND => {
            reject_disconnect_routing_fields(object)?;
            Ok(NoteOp::DisconnectRouting {
                edge_id: read_id(object, ROUTING_EDGE_FIELD)?,
            })
        }
        ADD_TRACK_KIND => {
            let (track, derived_id_from_batch) = parse_new_track(object, index)?;
            Ok(NoteOp::AddTrack {
                track,
                derived_id_from_batch,
            })
        }
        DUPLICATE_TRACK_KIND => {
            reject_duplicate_track_fields(object)?;
            let name = match object.get(DUPLICATE_TRACK_NAME_FIELD) {
                None | Some(Value::Null) => None,
                Some(value) => Some(read_non_empty_string(
                    DUPLICATE_TRACK_KIND,
                    value,
                    DUPLICATE_TRACK_NAME_FIELD,
                    "duplicateTrackNameMustBeNonEmptyString",
                )?),
            };
            let name = match name {
                Some(name) => Some(validate_display_name(
                    name,
                    DUPLICATE_TRACK_NAME_FIELD,
                    "track name",
                )?),
                None => None,
            };
            if let Some(name) = &name {
                reject_name_too_long(name, DUPLICATE_TRACK_NAME_FIELD, "track name")?;
            }
            Ok(NoteOp::DuplicateTrack {
                track_id: read_id(object, DUPLICATE_TRACK_SOURCE_FIELD)?,
                new_track_id: read_optional_id(object, DUPLICATE_TRACK_NEW_ID_FIELD)?,
                name,
            })
        }
        ADD_ROUTING_NODE_KIND => {
            reject_add_routing_node_fields(object)?;
            Ok(NoteOp::AddRoutingNode {
                node_id: read_id(object, ROUTING_NODE_FIELD)?,
            })
        }
        REMOVE_ROUTING_NODE_KIND => {
            reject_remove_routing_node_fields(object)?;
            Ok(NoteOp::RemoveRoutingNode {
                node_id: read_id(object, ROUTING_NODE_FIELD)?,
            })
        }
        REMOVE_SECTION_KIND => {
            reject_remove_section_fields(object)?;
            let has_id = !matches!(object.get(SECTION_FIELD), None | Some(Value::Null));
            let section_name = match object.get(SECTION_NAME_REF_FIELD) {
                None | Some(Value::Null) => None,
                Some(Value::String(name)) => Some(name.clone()),
                Some(_) => {
                    return Err(Fault::invalid_param_msg(
                        "`removeSection.sectionName` 必须是字符串".to_owned(),
                    ));
                }
            };
            if has_id && section_name.is_some() {
                return Err(
                    fault_json!(invalid_param, "`removeSection` 只能给 `sectionId` 与 `sectionName` 其中一个（并存时不猜）"
                        .to_owned(), "reason": "sectionRefConflict",
                        "hint": "只给一个，或确认它们指向同一段落",),
                );
            }
            let section_id = if has_id {
                read_id(object, SECTION_FIELD)?
            } else if section_name.is_none() {
                return Err(Fault::invalid_param_msg(
                    "缺少必填参数 `sectionId`（或 `sectionName`，按名取走段落）".to_owned(),
                ));
            } else {
                EntityId::default()
            };
            Ok(NoteOp::RemoveSection {
                section_id,
                section_name,
            })
        }
        REMOVE_SCENE_KIND => {
            reject_remove_scene_fields(object)?;
            Ok(NoteOp::RemoveScene {
                scene_id: read_id(object, SCENE_FIELD)?,
            })
        }
        SET_SECTION_KIND => {
            reject_unknown_keys(
                object,
                &SET_SECTION_OP_FIELDS,
                SET_SECTION_KIND,
                "unknownSetSectionOpField",
            )?;
            let payload = object
                .get(SECTION_PAYLOAD_FIELD)
                .and_then(Value::as_object)
                .ok_or_else(|| missing(SECTION_PAYLOAD_FIELD, "对象"))?;
            reject_set_section_fields(payload)?;
            let section_id = read_id(payload, SECTION_FIELD)?;
            let create =
                read_optional_object_bool(SECTION_PAYLOAD_FIELD, payload, SECTION_CREATE_FIELD)?
                    .unwrap_or(false);
            let patch = parse_section_patch(payload)?;
            if create && patch.name.is_none() {
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_SECTION_KIND}` 且 `{SECTION_CREATE_FIELD}: true` 时必须给出 \
                         `{SECTION_NAME_FIELD}`: 模型的 `SectionV3::name` 没有校验, \
                         空名会静默落盘"
                    ), "field": format!("{SECTION_PAYLOAD_FIELD}.{SECTION_NAME_FIELD}"),
                        "reason": "sectionNameRequiredWhenCreating",
                        "hint": "新建段落必须有名 (`name` 是非空字符串); \
                                 只想改名字/区间/色标就不要给 `create: true`",));
            }
            if !create && patch.is_empty() {
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_SECTION_KIND}` 更新至少要给一个可改字段 \
                         (`{SECTION_NAME_FIELD}`/`{SECTION_START_FIELD}`/`{SECTION_END_FIELD}`/`{SECTION_COLOR_FIELD}`), \
                         空字段更新不静默成功"
                    ), "reason": "sectionPatchIsEmpty",
                        "hint": "只给 sectionId 的更新不改任何字段; 要改名/区间/色标请带上对应字段",));
            }
            Ok(NoteOp::SetSection {
                section_id,
                create,
                patch,
            })
        }
        INSERT_TIME_KIND => {
            reject_unknown_keys(
                object,
                &INSERT_TIME_FIELDS,
                INSERT_TIME_KIND,
                "unknownInsertTimeField",
            )?;
            let at_tick = read_u64(object, INSERT_TIME_AT_TICK_FIELD)?;
            let max = yeban_model::project::MAX_TIMELINE_TICK;
            if at_tick > max {
                return Err(fault_json!(out_of_range, format!(
                        "`{INSERT_TIME_AT_TICK_FIELD}` 越界: {at_tick} 超过时间轴上限 {max}"
                    ), "reason": "rippleTickOutOfRange",
                    "field": INSERT_TIME_AT_TICK_FIELD,
                    "value": at_tick,
                    "max": max,
                    "opIndex": index,));
            }
            let delta_ticks = read_i64(object, INSERT_TIME_DELTA_TICKS_FIELD)?;
            if delta_ticks == 0 {
                return Err(fault_json!(invalid_param, format!(
                        "`{INSERT_TIME_DELTA_TICKS_FIELD}` 不能为 0：没有要插入或移除的时间，拒绝静默空操作"
                    ), "reason": "rippleDeltaZero",
                    "field": INSERT_TIME_DELTA_TICKS_FIELD,
                    "opIndex": index,
                    "hint": "正数 = 在 atTick 插入时间（后面的内容右移）；负数 = 移除时间（后面的内容左移）",));
            }
            Ok(NoteOp::InsertTime {
                at_tick,
                delta_ticks,
            })
        }
        SET_SCENE_KIND => {
            reject_set_scene_op_fields(object)?;
            let payload = object
                .get(SCENE_PAYLOAD_FIELD)
                .and_then(Value::as_object)
                .ok_or_else(|| missing(SCENE_PAYLOAD_FIELD, "对象"))?;
            reject_set_scene_fields(payload)?;
            let scene_id = read_id(payload, SCENE_FIELD)?;
            let create = read_optional_scene_bool(payload, SCENE_CREATE_FIELD)?.unwrap_or(false);
            let patch = parse_scene_patch(payload)?;
            if create && patch.name.is_none() {
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_SCENE_KIND}` 且 `{SCENE_CREATE_FIELD}: true` 时必须给出 \
                         `{SCENE_NAME_FIELD}`: 模型的 `SceneV3::name` 没有校验, \
                         空名会静默落盘"
                    ), "field": format!("{SCENE_PAYLOAD_FIELD}.{SCENE_NAME_FIELD}"),
                        "reason": "sceneNameRequiredWhenCreating",
                        "hint": "新建场景必须有名 (`name` 是非空字符串); \
                                 只想改名字/速度/色标就不要给 `create: true`",));
            }
            if !create && patch.is_empty() {
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_SCENE_KIND}` 更新至少要给一个可改字段 \
                         (`{SCENE_NAME_FIELD}`/`{SCENE_TEMPO_FIELD}`/`{SCENE_COLOR_FIELD}`), \
                         空字段更新不静默成功"
                    ), "reason": "scenePatchIsEmpty",
                        "hint": "只给 sceneId 的更新不改任何字段; 要改名/速度/色标请带上对应字段",));
            }
            Ok(NoteOp::SetScene {
                scene_id,
                create,
                patch,
            })
        }
        "setTrackVolume" | "setTrackGain" | "setVolume" => {
            reject_unknown_keys(
                object,
                &[
                    "kind",
                    SET_PARAM_VALUE_FIELD,
                    "volumeDb",
                    "gainDb",
                    SET_PARAM_TRACK_FIELD,
                ],
                "setTrackVolume",
                "unknownSetTrackVolumeField",
            )?;
            let value = read_aliased_number(
                object,
                "setTrackVolume",
                &[SET_PARAM_VALUE_FIELD, "volumeDb", "gainDb"],
            )?;
            Ok(NoteOp::SetParam {
                lane: StaticLane::TrackVolume,
                value,
                delta: false,
                track_id: read_optional_id(object, SET_PARAM_TRACK_FIELD)?,
            })
        }
        "setTrackPan" | "setPan" => {
            reject_unknown_keys(
                object,
                &["kind", SET_PARAM_VALUE_FIELD, "pan", SET_PARAM_TRACK_FIELD],
                "setTrackPan",
                "unknownSetTrackPanField",
            )?;
            let value =
                read_aliased_number(object, "setTrackPan", &[SET_PARAM_VALUE_FIELD, "pan"])?;
            Ok(NoteOp::SetParam {
                lane: StaticLane::TrackPan,
                value,
                delta: false,
                track_id: read_optional_id(object, SET_PARAM_TRACK_FIELD)?,
            })
        }
        DELETE_RANGE_KIND => {
            reject_unknown_keys(
                object,
                &DELETE_RANGE_FIELDS,
                DELETE_RANGE_KIND,
                "unknownDeleteRangeField",
            )?;
            let start_tick = read_required_u64(object, "startTick")?;
            let end_tick = read_required_u64(object, "endTick")?;
            let track_ids = match object.get("trackIds") {
                None | Some(Value::Null) => None,
                Some(Value::Array(items)) => {
                    if items.len() > MAX_BATCH_IDS {
                        return Err(fault_json!(invalid_param,
                            format!("`deleteRange.trackIds` 有 {} 项，超过批量上限 {MAX_BATCH_IDS}；请分批处理（本次未执行）", items.len()),
                            "field": "trackIds",
                            "reason": "batchTooLarge",
                            "affectedIdCount": items.len(),
                            "maxBatchIds": MAX_BATCH_IDS,
                            "hint": "省略 trackIds 或传 null 表示全部轨；只处理部分轨时每批至多给 1024 条音轨 ULID"));
                    }
                    if items.is_empty() {
                        return Err(fault_json!(invalid_param,
                            "`deleteRange.trackIds` 不得为空数组；要处理全部轨请省略 trackIds 或传 null",
                            "field": "trackIds",
                            "reason": "emptyTrackIds",
                            "hint": "省略 trackIds 或传 null 表示全部轨；只处理部分轨时至少给一条音轨 ULID"));
                    }
                    let mut ids = Vec::with_capacity(items.len());
                    for (position, item) in items.iter().enumerate() {
                        let Some(text) = item.as_str() else {
                            return Err(fault_json!(invalid_param,
                                format!("`deleteRange.trackIds[{position}]` 必须是 26 字符 ULID 字符串，实际收到 {item}"),
                                "field": format!("trackIds[{position}]"),
                                "reason": "invalidTrackId",
                                "received": item));
                        };
                        let id = EntityId::from_str(text).map_err(|error| fault_json!(invalid_param,
                            format!("`deleteRange.trackIds[{position}]` 不是合法 ULID: {error}"),
                            "field": format!("trackIds[{position}]"),
                            "reason": "invalidTrackId",
                            "received": text,
                            "hint": "音轨身份由 `yeban_query_project` 的 `tracks` 报出（26 字符 ULID）"))?;
                        ids.push(id);
                    }
                    Some(ids)
                }
                Some(other) => {
                    return Err(fault_json!(invalid_param,
                        format!("`deleteRange.trackIds` 必须是音轨 ULID 字符串数组或 null，实际收到 {other}"),
                        "field": "trackIds",
                        "reason": "trackIdsMustBeArray",
                        "hint": "省略 trackIds 或传 null 表示全部轨；只处理部分轨时给字符串数组"));
                }
            };
            Ok(NoteOp::DeleteRange {
                start_tick,
                end_tick,
                track_ids,
            })
        }
        other => Err(unknown_kind_fault(other)),
    }
}

/// 非音频片段用 `setClipPlacementFade` 改淡值时的结构化拒绝。
fn reject_set_clip_placement_fade_on_non_audio(clip_id: &EntityId) -> Fault {
    fault_json!(invalid_param, format!(
            "`{SET_CLIP_PLACEMENT_FADE_KIND}` 只适用于**音频**片段: 片段 {clip_id} 是 MIDI/乐器内容，渲染路径不使用淡入淡出"
        ), "reason": "placementFieldNotApplicable",
            "field": FADE_IN_TICKS_FIELD,
            "placementKind": SET_CLIP_PLACEMENT_FADE_KIND,
            "clipId": clip_id.to_canonical_string(),
            "clipContent": "midi",
            "hint": "MIDI 片段没有可淡的音频包络；要淡入淡出就把音频片段摆上来，或改用音频片段",)
}

/// Compile one `setClipPlacementFade` against the current project state.
/// Extracted so the batch compiler can collect fade failures across the
/// whole batch (like `setParam`) instead of aborting at the first bad
/// member: a valid-but-MIDI placement ahead of a bogus id must not mask
/// the nonexistent placement (ISS-MYA8IRL7-C31220).
fn compile_set_clip_placement_fade(
    project: &YebanProjectV1,
    track_id: &EntityId,
    placement_id: &EntityId,
    new_fade_in_ticks: Option<Option<u64>>,
    new_fade_out_ticks: Option<Option<u64>>,
) -> Result<Op, Fault> {
    let track = require_track(
        project,
        track_id,
        "placementTrackNotFound",
        "没有摆放可以改淡入淡出",
    )?;
    let placement = track.clips.get(placement_id).ok_or_else(|| {
        fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "reason": "clipPlacementNotFound",
                "hint": clip_placement_not_found_hint(track, placement_id),)
    })?;
    let entry = project.clip_pool.get(&placement.clip_id).ok_or_else(|| {
        fault_json!(clip_not_found, format!(
                "摆放 {placement_id} 引用的片段 {} 不在片段池里, 不能改淡入淡出",
                placement.clip_id
            ), "reason": "placementClipNotFound",
                "placementId": placement_id.to_canonical_string(),
                "clipId": placement.clip_id.to_canonical_string(),)
    })?;
    if !matches!(entry.content, ClipContent::Audio { .. }) {
        return Err(reject_set_clip_placement_fade_on_non_audio(
            &placement.clip_id,
        ));
    }
    // 三态解析（T-FIX-2020352）：省略保留该摆放现值，显式 null 清除。
    let resolved_fade_in = new_fade_in_ticks.unwrap_or(placement.fade_in_ticks);
    let resolved_fade_out = new_fade_out_ticks.unwrap_or(placement.fade_out_ticks);
    let fade_in = resolved_fade_in.unwrap_or(0);
    let fade_out = resolved_fade_out.unwrap_or(0);
    if resolved_fade_in == Some(0)
        || resolved_fade_out == Some(0)
        || fade_in
            .checked_add(fade_out)
            .is_none_or(|total| total > placement.duration_ticks)
    {
        return Err(fault_json!(out_of_range, format!(
                "摆放淡入淡出越界: fadeIn={fade_in}, fadeOut={fade_out}，摆放长度={} (每端必须 > 0 且两端之和 <= 长度)",
                placement.duration_ticks
            ), "reason": "clipFadeOutOfRange",
                "field": SET_CLIP_PLACEMENT_FADE_KIND,
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "received": {"fadeInTicks": fade_in, "fadeOutTicks": fade_out},
                "fadeInTicks": fade_in,
                "fadeOutTicks": fade_out,
                "durationTicks": placement.duration_ticks,));
    }
    Ok(Op::SetClipPlacementFade {
        track_id: *track_id,
        placement_id: *placement_id,
        old_fade_in_ticks: placement.fade_in_ticks,
        old_fade_out_ticks: placement.fade_out_ticks,
        new_fade_in_ticks: resolved_fade_in,
        new_fade_out_ticks: resolved_fade_out,
    })
}

/// 解析 `addChord` / `addNotes` 的 `notes` 数组（T-FIX-831）。
fn parse_note_batch(
    object: &Map<String, Value>,
    kind: &str,
    op_index: usize,
    chord: bool,
) -> Result<Vec<MidiNote>, Fault> {
    let field = if chord {
        ADD_CHORD_NOTES_FIELD
    } else {
        ADD_NOTES_NOTES_FIELD
    };
    let array = object
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| missing(field, "数组"))?;
    if array.is_empty() {
        return Err(
            fault_json!(invalid_param, format!("`{kind}` 的 `{field}` 不得为空数组（空操作不是一次编辑请求）"), "reason": "emptyNoteBatch",
                "kind": kind,
                "opIndex": op_index,),
        );
    }
    let mut notes = Vec::with_capacity(array.len());
    for (note_index, item) in array.iter().enumerate() {
        let note_object = item.as_object().ok_or_else(|| {
            Fault::invalid_param_msg(format!("`{kind}` 的 `{field}[{note_index}]` 必须是对象"))
        })?;
        notes.push(parse_note(note_object)?);
    }
    let mut seen_notes = std::collections::HashSet::<(u64, u8, u64)>::with_capacity(notes.len());
    for (index, note) in notes.iter().enumerate() {
        if !seen_notes.insert((note.start_tick, note.pitch, note.duration_ticks)) {
            return Err(fault_json!(invalid_param, format!(
                    "`{kind}` 的 `{field}[{index}]` 与同批另一音符的 \
                     (startTick, pitch, durationTicks) 完全相同，会派生出同一个音符身份"
                ), "reason": "duplicateNoteInBatch",
                    "kind": kind,
                    "opIndex": op_index,
                    "noteIndex": index,
                    "startTick": note.start_tick,
                    "pitch": note.pitch,
                    "durationTicks": note.duration_ticks,));
        }
    }
    if chord {
        let anchor = notes[0].start_tick;
        for (note_index, note) in notes.iter().enumerate() {
            if note.start_tick != anchor {
                return Err(fault_json!(invalid_param, format!(
                        "`{kind}` 第 {op_index} 组（ops[{op_index}]）的起点不齐：\
                         第 {note_index} 个音符起点 {} ≠ 同组起点 {anchor}",
                        note.start_tick
                    ), "reason": "chordStartTickMismatch",
                        "kind": kind,
                        "opIndex": op_index,
                        "noteIndex": note_index,
                        "chordStartTick": anchor,
                        "startTick": note.start_tick,));
            }
        }
    }
    Ok(notes)
}

/// 读 `setTrackSampler` 的 `sampler` 值 ⇒ 模型绑定（`None` = 解绑）。
fn read_sampler_binding(value: &Value) -> Result<Option<SamplerBinding>, Fault> {
    match value {
        Value::Null => Ok(None),
        Value::Object(binding) => {
            reject_unknown_keys(
                binding,
                &SET_TRACK_SAMPLER_OBJECT_FIELDS,
                SET_TRACK_SAMPLER_KIND,
                "unknownSamplerBindingField",
            )?;
            let path = match binding.get(SET_TRACK_SAMPLER_PATH_FIELD) {
                None => {
                    return Err(missing(
                        "sampler.path",
                        "非空字符串（对象形 sampler 必须给 path）",
                    ));
                }
                Some(path_value) => read_sampler_path_string(
                    SET_TRACK_SAMPLER_SAMPLER_FIELD,
                    path_value,
                    SET_TRACK_SAMPLER_PATH_FIELD,
                    "trackSamplerMustBeNonEmptyString",
                )?,
            };
            Ok(Some(SamplerBinding {
                note_octave_override: read_sampler_octave_override(binding)?,
                path,
            }))
        }
        _ => Ok(Some(SamplerBinding {
            note_octave_override: None,
            path: read_sampler_path_string(
                SET_TRACK_SAMPLER_KIND,
                value,
                SET_TRACK_SAMPLER_SAMPLER_FIELD,
                "trackSamplerMustBeNonEmptyString",
            )?,
        })),
    }
}

/// 读对象形 `sampler` 的八度覆盖 (c)：缺键 / `null` ⇒ `None`（不设覆盖、
fn read_sampler_octave_override(binding: &Map<String, Value>) -> Result<Option<i32>, Fault> {
    let value = some_or_return!(
        binding.get(SET_TRACK_SAMPLER_OCTAVE_OVERRIDE_FIELD),
        Ok(None)
    );
    if value.is_null() {
        return Ok(None);
    }
    let step = value.as_i64().and_then(|raw| i32::try_from(raw).ok());
    match step {
        Some(step) if SamplerBinding::is_valid_octave_override(step) => Ok(Some(step)),
        _ => Err(fault_json!(invalid_param, format!(
                "`setTrackSampler.sampler.noteOctaveOverride` 必须是八度步整数（-24/-12/0/12/24）或 null, 实际收到 {value}"
            ), "field": "sampler.noteOctaveOverride",
                "reason": "samplerOctaveOverrideMustBeOctaveStep",
                "received": value,)),
    }
}

/// 解析 `setLyrics` 的 `lines` 数组（每行 `{startTick, text}`，整体替换）。
fn parse_lyric_lines(raw: &Value) -> Result<Vec<yeban_model::lyrics::LyricLine>, Fault> {
    let items = raw.as_array().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{SET_LYRICS_LINES_FIELD}` 必须是数组, 实际收到 {raw}"), "field": SET_LYRICS_LINES_FIELD,
                "reason": "lyricsLinesMustBeArray",)
    })?;
    let mut lines = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object().ok_or_else(|| {
            fault_json!(invalid_param, format!("`{SET_LYRICS_LINES_FIELD}` 的每一行必须是对象, 实际收到 {item}"), "field": SET_LYRICS_LINES_FIELD,
                    "reason": "lyricLineMustBeObject",)
        })?;
        reject_unknown_keys(
            object,
            &LYRIC_LINE_FIELDS,
            SET_LYRICS_KIND,
            "unknownSetLyricsField",
        )?;
        lines.push(yeban_model::lyrics::LyricLine {
            start_tick: read_required_u64(object, LYRIC_LINE_START_TICK_FIELD)?,
            text: read_required_string(object, LYRIC_LINE_TEXT_FIELD)?,
        });
    }
    Ok(lines)
}

/// 解析 `setKeySignature` 的 `keySignature` 字段。
fn parse_key_signature(value: &Value) -> Result<Option<KeySignature>, Fault> {
    if value.is_null() {
        return Ok(None);
    }
    let object = value.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{SET_KEY_SIGNATURE_FIELD}` 必须是对象或 null, 实际收到 {value}"
        ))
    })?;
    reject_unknown_keys(
        object,
        &KEY_SIGNATURE_FIELDS,
        SET_KEY_SIGNATURE_KIND,
        "unknownKeySignatureField",
    )?;
    let sf_val = object
        .get(KEY_SIGNATURE_SHARPS_FLATS_FIELD)
        .ok_or_else(|| missing(KEY_SIGNATURE_SHARPS_FLATS_FIELD, "整数 (-7..=7)"))?;
    let sf = sf_val.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{KEY_SIGNATURE_SHARPS_FLATS_FIELD}` 必须是整数, 实际收到 {sf_val}"
        ))
    })?;
    if !(-7..=7).contains(&sf) {
        return Err(
            fault_json!(out_of_range, format!("`{KEY_SIGNATURE_SHARPS_FLATS_FIELD}` 越界: {sf} 不在 -7..=7"), "field": KEY_SIGNATURE_SHARPS_FLATS_FIELD,
                "value": sf,
                "min": -7,
                "max": 7,),
        );
    }
    let is_minor_val = object
        .get(KEY_SIGNATURE_IS_MINOR_FIELD)
        .ok_or_else(|| missing(KEY_SIGNATURE_IS_MINOR_FIELD, "布尔值"))?;
    let is_minor = is_minor_val.as_bool().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{KEY_SIGNATURE_IS_MINOR_FIELD}` 必须是布尔值, 实际收到 {is_minor_val}"
        ))
    })?;
    let ks = KeySignature {
        sharps_flats: sf as i8,
        is_minor,
    };
    ks.validate().map_err(|e| from_model("调号校验", &e))?;
    Ok(Some(ks))
}

/// 通用的"只认这几个键"检查（⛔ 多写一个键不静默丢弃）。
fn reject_unknown_keys_full(
    object: &Map<String, Value>,
    allowed: &[&str],
    kind: &str,
    reason: &str,
    supported_key: &str,
    hint: Option<&str>,
) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let mut data = Map::new();
    data.insert("reason".to_owned(), Value::from(reason));
    data.insert(
        "unsupportedFields".to_owned(),
        serde_json::json!(bounded_echo_items(&unknown)),
    );
    data.insert(
        "unsupportedFieldsTotal".to_owned(),
        Value::from(unknown.len()),
    );
    data.insert(
        "unsupportedFieldsTruncated".to_owned(),
        Value::from(unknown.len() > MAX_ECHO_LIST_ITEMS),
    );
    data.insert(supported_key.to_owned(), serde_json::json!(allowed));
    if let Some(h) = hint {
        data.insert("hint".to_owned(), Value::from(h));
    }
    Err(Fault::invalid_param(
        format!(
            "`{kind}` 操作里有不支持的键: {} (支持集合只有 {allowed:?})",
            bounded_echo_text(&unknown)
        ),
        Value::Object(data),
    ))
}

fn reject_unknown_keys(
    object: &Map<String, Value>,
    allowed: &[&str],
    kind: &str,
    reason: &str,
) -> Result<(), Fault> {
    reject_unknown_keys_full(object, allowed, kind, reason, "supportedFields", None)
}

macro_rules! define_key_rejectors {
    ($(($name:ident, $allowed:expr, $kind:expr, $reason:expr);)*) => {
        $(
            fn $name(object: &Map<String, Value>) -> Result<(), Fault> {
                reject_unknown_keys(object, $allowed, $kind, $reason)
            }
        )*
    };
    (full $(($name:ident, $allowed:expr, $kind:expr, $reason:expr, $supported_key:expr, $hint:expr);)*) => {
        $(
            fn $name(object: &Map<String, Value>) -> Result<(), Fault> {
                reject_unknown_keys_full(object, $allowed, $kind, $reason, $supported_key, $hint)
            }
        )*
    };
}

define_key_rejectors! {
    (reject_set_note_timing_fields, &SET_NOTE_TIMING_FIELDS,
        SET_NOTE_TIMING_KIND,
        "unknownSetNoteTimingField");
    (reject_set_note_expression_fields, &SET_NOTE_EXPRESSION_FIELDS,
        SET_NOTE_EXPRESSION_KIND,
        "unknownSetNoteExpressionField");
    (reject_set_note_pitch_shape_fields, &SET_NOTE_PITCH_SHAPE_FIELDS,
        SET_NOTE_PITCH_SHAPE_KIND,
        "unknownSetNotePitchShapeField");
    (reject_set_track_color_fields, &SET_TRACK_COLOR_FIELDS,
        SET_TRACK_COLOR_KIND,
        "unknownSetTrackColorField");
    (reject_set_clip_placement_loop_fields, &SET_CLIP_PLACEMENT_LOOP_FIELDS,
        SET_CLIP_PLACEMENT_LOOP_KIND,
        "unknownSetClipPlacementLoopField");
    (reject_set_lyrics_fields, &SET_LYRICS_FIELDS,
        SET_LYRICS_KIND,
        "unknownSetLyricsField");
    (reject_set_time_signature_fields, &SET_TIME_SIGNATURE_FIELDS,
        SET_TIME_SIGNATURE_KIND,
        "unknownSetTimeSignatureField");
    (reject_set_key_signature_fields, &SET_KEY_SIGNATURE_FIELDS,
        SET_KEY_SIGNATURE_KIND,
        "unknownSetKeySignatureField");
    (reject_set_tempo_point_fields, &SET_TEMPO_POINT_FIELDS,
        SET_TEMPO_POINT_KIND,
        "unknownSetTempoPointField");
    (reject_set_section_fields, &SET_SECTION_FIELDS,
        SET_SECTION_KIND,
        "unknownSetSectionField");
}

define_key_rejectors! { full
    (reject_move_fields, &MOVE_FIELDS,
        "move",
        "unknownMoveField",
        "supportedFields",
        Some(
            "`move` 只接受 `kind`/`noteId`/`deltaTick`/`deltaPitch`；片段与音轨寻址请放在工具顶层 `clipId`/`trackId`，不接受 per-op `clipId`/`trackId`（跨片段请按顶层 `clipId` 分批调用）；如需移动音频或 MIDI 片段摆放，请改用顶层 `placement: { kind: \"move\", placementId, startTick }`（或批量 `moves`）",
        ));
    (reject_routing_gain_fields, &SET_ROUTING_GAIN_FIELDS,
        SET_ROUTING_GAIN_KIND,
        "unknownRoutingGainField",
        "supportedRoutingGainFields",
        Some(
            "增益字段是 `value` (不是 `gainDb`); 路由边由操作对象自带的 \
                     `edgeId` 寻址, 嵌套的 `trackId` 不会被读取",
        ));
    (reject_disconnect_routing_fields, &DISCONNECT_ROUTING_FIELDS,
        DISCONNECT_ROUTING_KIND,
        "unknownDisconnectRoutingField",
        "supportedDisconnectRoutingFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `edgeId`); 断开前的整条边由 \
                     `compile` 从当前文档读, 不需要 (也不接受) 调用方声明",
        ));
    (reject_connect_routing_fields, &CONNECT_ROUTING_FIELDS,
        CONNECT_ROUTING_KIND,
        "unknownConnectRoutingField",
        "supportedConnectRoutingFields",
        Some(
            "本形态是**平铺**的 (⛔ 不嵌套 `edge: {{...}}` 对象): \
                     `edgeId`/`sourceNode`/`destinationNode`/`edgeKind` 四个必填, \
                     `gainDb` 可选 (`null` 或省略都 = 单位增益)",
        ));
    (reject_add_track_fields, &ADD_TRACK_FIELDS,
        ADD_TRACK_KIND,
        "unknownAddTrackField",
        "supportedAddTrackFields",
        Some(
            "本形态只收 `kind`/`trackId`/`name`/`trackKind` 四个键; 四个集合 \
                     (devices/macros/automationLanes/clips) 与 folderId/color 以及五个 \
                     混音标量**不在**载荷里 —— 新实体用**空形状** (见本形态的文档)",
        ));
    (reject_duplicate_track_fields, &DUPLICATE_TRACK_FIELDS,
        DUPLICATE_TRACK_KIND,
        "unknownDuplicateTrackField",
        "supportedDuplicateTrackFields",
        Some(
            "本形态只认 `kind` / `trackId`（源轨，必填）/ `newTrackId` / `name`；\
                     源轨身份取自 `yeban_query_project` 的 `tracks` 字段，新轨身份经\
                     成功回执 `createdTrackIds[]` 点名",
        ));
    (reject_add_routing_node_fields, &ADD_ROUTING_NODE_FIELDS,
        ADD_ROUTING_NODE_KIND,
        "unknownAddRoutingNodeField",
        "supportedAddRoutingNodeFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `nodeId`); 节点身份由 \
                     `yeban_query_project` 的 `routing_graph.nodes` 报出 —— ⚠ 模型**不要求**\
                     它对应一条真实音轨 (只查节点不重复、且每条边的两端都在 `nodes` 里), \
                     所以存量音轨要先 `addRoutingNode` 才成为节点 (`addTrack` 新建的轨已自动接线); 边由 `edgeId` \
                     寻址 (节点与边是两种实体)",
        ));
    (reject_remove_routing_node_fields, &REMOVE_ROUTING_NODE_FIELDS,
        REMOVE_ROUTING_NODE_KIND,
        "unknownRemoveRoutingNodeField",
        "supportedRemoveRoutingNodeFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `nodeId`); 节点身份取自 \
                     `yeban_query_project` 的 `routing_graph.nodes`, 边由 `edgeId` 寻址 \
                     (那个键属于 `setRoutingGain` / `disconnectRouting`)",
        ));
    (reject_remove_section_fields, &REMOVE_SECTION_FIELDS,
        REMOVE_SECTION_KIND,
        "unknownRemoveSectionField",
        "supportedRemoveSectionFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `sectionId` / `sectionName`，后两者二选一); 段落身份取自 \
                     `yeban_query_project` 的 `entities[]` 里 `kind == \"section\"` 的条目, \
                     撤销载荷 `previousSection` 由服务端从当前文档读 (不接受调用方声明)",
        ));
    (reject_remove_scene_fields, &REMOVE_SCENE_FIELDS,
        REMOVE_SCENE_KIND,
        "unknownRemoveSceneField",
        "supportedRemoveSceneFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `sceneId`); 场景身份取自 \
                     `yeban_query_project` 的 `entities[]` 里 `kind == \"scene\"` 的条目, \
                     撤销载荷 `previousScene` 由服务端从当前文档读 (不接受调用方声明)",
        ));
    (reject_remove_track_fields, &REMOVE_TRACK_FIELDS,
        REMOVE_TRACK_KIND,
        "unknownRemoveTrackField",
        "supportedRemoveTrackFields",
        Some(
            "本形态的载荷是空的 (只认 `kind` 与 `trackId`); 音轨身份取自 \
                     `yeban_query_project` 的 `tracks` 字段, 撤销载荷 `previousTrack` \
                     由服务端从当前文档读 (不接受调用方声明)",
        ));
    (reject_remove_device_fields, &REMOVE_DEVICE_FIELDS,
        REMOVE_DEVICE_KIND,
        "unknownRemoveDeviceField",
        "supportedRemoveDeviceFields",
        Some(
            "本形态只认 `kind` / `trackId` / `deviceId`; 设备身份取自 \
                     `yeban_query_project` 的 `project.tracks.<trackId>.devices[].id`, \
                     撤销载荷 `previousDevice` 由服务端从当前文档读 (不接受调用方声明)",
        ));
    (reject_move_device_fields, &MOVE_DEVICE_FIELDS,
        MOVE_DEVICE_KIND,
        "unknownMoveDeviceField",
        "supportedMoveDeviceFields",
        Some(
            "本形态只认 `kind` / `trackId` / `fromSlot` / `toSlot`; 槽位来自 \
                     `yeban_query_project` 的 `project.tracks.<trackId>.devices[]` 数组下标",
        ));
    (reject_set_scene_op_fields, &SET_SCENE_OP_FIELDS,
        SET_SCENE_KIND,
        "unknownSetSceneOpField",
        "supportedSetSceneOpFields",
        Some(
            "寻址与属性都在 `scene` 对象里 (与 `removeScene` 不同: 那个把 \
                     `sceneId` 放在操作对象顶层)",
        ));
    (reject_set_asset_fields, &SET_ASSET_FIELDS,
        SET_ASSET_KIND,
        "unknownSetAssetField",
        "supportedSetAssetFields",
        Some(
            "可改的只有 `license` / `originalPath`; \
                     `hash`/`byteLen`/`mediaKind` 是**内容身份或内容事实**, ⛔ 不可改",
        ));
    (reject_remove_asset_fields, &REMOVE_ASSET_FIELDS,
        REMOVE_ASSET_KIND,
        "unknownRemoveAssetField",
        "supportedRemoveAssetFields",
        Some(
            "本形态**自带寻址**: 资产身份写在操作对象的 `assetHash` 上 \
                     (⛔ 不是工具顶层的 `trackId`/`clipId`)",
        ));
    (reject_remove_clip_fields, &REMOVE_CLIP_FIELDS,
        REMOVE_CLIP_KIND,
        "unknownRemoveClipField",
        "supportedRemoveClipFields",
        Some("要取走的片段池条目是工具顶层的 `clipId` (这个形态自带空载荷)"));
}

/// 读一个**必填**的有限 `f64`（必须是 JSON 数字）。
fn read_required_finite_f64(object: &Map<String, Value>, field: &str) -> Result<f64, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "数字"))?;
    let number = raw.as_f64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是数字, 实际收到 {}", bounded_value_echo(raw)), "field": field, "reason": "valueMustBeNumber")
    })?;
    if !number.is_finite() {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 必须有限, 实际收到 {number}"), "field": field,
                "reason": "nonFiniteValue",
                "value": number,
                "narrowedToF32": false,),
        );
    }
    Ok(number)
}

/// 读一个**必填**字符串（⛔ 不查空串、⛔ 不查长度 —— 模型与 schema 都没有这两条约束）。
fn read_required_string(object: &Map<String, Value>, field: &str) -> Result<String, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "字符串"))?;
    raw.as_str().map(str::to_owned).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })
}

/// 读一个**必填**的路由类型名（取值与线协议逐字相同，⛔ 不发明拼写）。
fn read_required_routing_kind(
    object: &Map<String, Value>,
    field: &str,
) -> Result<RoutingKind, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "路由类型名"))?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })?;
    match text {
        "TrackToBus" => Ok(RoutingKind::TrackToBus),
        "BusToMaster" => Ok(RoutingKind::BusToMaster),
        "SendToAux" => Ok(RoutingKind::SendToAux),
        "Sidechain" => Ok(RoutingKind::Sidechain),
        other => Err(fault_json!(invalid_param, format!(
                "`{field}` 不是规范的路由类型: {other} \
                 (规范名与线协议逐字相同: TrackToBus / BusToMaster / SendToAux / Sidechain)"
            ), "field": field,
                "reason": "unknownRoutingKind",
                "received": other,
                "allowed": ["TrackToBus", "BusToMaster", "SendToAux", "Sidechain"],)),
    }
}

/// 校验显示名：非空、非纯空白、不含控制字符或零宽不可见格式字符，
/// 且须有可见基字（纯组合标记如 U+0301 单独出现渲染不可见，
/// T-FIX-2020681）。创建与改名共用同一守卫（T-66）：clip/device/preset
/// 的创建名与 `setClipName`/`setDeviceName`/`setTrackName` 同口径，
/// 不许创建路径绕过。字符口径只定义在 `yeban_model::display_name`
/// 一处；通过后返回 NFC 规范形，视觉相同名（NFC/NFD）收敛为同一
/// 字符串，既有重名守卫随之响亮拒绝。长度上限按**原始输入**码点
/// 判定（T-FIX-2021201，与 `setTitle`/`setAuthor` T-FIX-2021216 同
/// 口径）：规范化前先判原始长度，原始超限不得被 NFC 收缩绕过，
/// `nameTooLong` 错误里的 `actualLength` 也不得是收缩后的数字。
/// 调用处随后的 `reject_name_too_long` 对规范形复核保留（规范形
/// 不长于原始输入，恒通过）。
pub(crate) fn validate_display_name(
    text: String,
    field: &str,
    label: &str,
) -> Result<String, Fault> {
    if !has_visible_base(&text) || text.chars().any(is_invisible_or_control) {
        return Err(fault_json!(
            invalid_param,
            format!("{label} must not be empty, whitespace-only, contain control/zero-width characters, or consist only of combining marks without a visible base character"),
            "reason": "parameterMustBeNonEmpty",
            "field": field,
        ));
    }
    reject_name_too_long(&text, field, label)?;
    Ok(normalize_display_name(&text))
}

/// 标题/作者类字段：可为空（缺省语义不变），非空时与显示名同守卫
/// （含无基字拒绝与 NFC 规范化，T-FIX-2020681），且与显示名共用
/// [`MAX_DISPLAY_NAME_CHARS`] 长度上限（T-FIX-2020655，超长响亮拒绝
/// `nameTooLong`，不截断）。长度判定与错误计数按**原始输入**码点
/// （T-FIX-2021216，与 `open_project` create 顶层 `maxLength` 同口径）：
/// 先判原始长度再归一化，原始超限不得被 NFC 收缩绕过、错误里报的
/// 实际长度也不得是收缩后的数字。归一化保留但不静默：改写发生时
/// 返回原始码点数，由 [`title_author_nfc_warnings`] 在 warnings 披露。
fn validate_title_like(
    text: String,
    field: &str,
    label: &str,
) -> Result<(String, Option<usize>), Fault> {
    if text.is_empty() {
        return Ok((text, None));
    }
    reject_name_too_long(&text, field, label)?;
    let raw_codepoints = text.chars().count();
    let normalized = validate_display_name(text.clone(), field, label)?;
    let rewritten = (normalized != text).then_some(raw_codepoints);
    Ok((normalized, rewritten))
}

/// `setTitle`/`setAuthor` 原始输入被 NFC 归一化改写时的 warnings
/// （T-FIX-2021216）：披露字段、原始与落盘码点数，不静默改写。
pub(crate) fn title_author_nfc_warnings(ops: &[NoteOp]) -> Vec<Value> {
    let mut warnings = Vec::new();
    for op in ops {
        let (kind, field, stored, raw) = match op {
            NoteOp::SetTitle {
                new_title,
                nfc_normalized_from_codepoints: Some(raw),
                ..
            } => (SET_TITLE_KIND, SET_TITLE_TITLE_FIELD, new_title, *raw),
            NoteOp::SetAuthor {
                new_author,
                nfc_normalized_from_codepoints: Some(raw),
                ..
            } => (SET_AUTHOR_KIND, SET_AUTHOR_AUTHOR_FIELD, new_author, *raw),
            _ => continue,
        };
        warnings.push(serde_json::json!({
            "code": "titleAuthorNfcNormalized",
            "kind": kind,
            "field": field,
            "rawCodepoints": raw,
            "storedCodepoints": stored.chars().count(),
            "message": "原始输入已按 NFC 规范形落盘（长度上限按原始输入码点判定）；回读值为规范形，与原始输入视觉相同但码点序列可能不同",
        }));
    }
    warnings
}

/// 统一显示名长度上限校验（Unicode 码点，错误点名上限与实际长度，不截断）。
pub(crate) fn reject_name_too_long(text: &str, field: &str, label: &str) -> Result<(), Fault> {
    let actual_length = text.chars().count();
    if actual_length > MAX_DISPLAY_NAME_CHARS {
        return Err(fault_json!(
            invalid_param,
            format!(
                "{label} 过长：{actual_length} 个 Unicode 码点，超过上限 {MAX_DISPLAY_NAME_CHARS}（`{field}` maxLength={MAX_DISPLAY_NAME_CHARS}）"
            ),
            "field": field,
            "reason": "nameTooLong",
            "maxLength": MAX_DISPLAY_NAME_CHARS,
            "actualLength": actual_length,
        ));
    }
    Ok(())
}

/// 读一个**必填**的非空字符串（⛔ 空串不做真值强转，直接拒绝）。
fn read_required_non_empty_string(
    object: &Map<String, Value>,
    field: &str,
) -> Result<String, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "非空字符串"))?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是非空字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })?;
    if text.trim().is_empty() || text.chars().any(is_invisible_or_control) {
        return Err(fault_json!(invalid_param, format!(
                "`{field}` 不能是空字符串、纯空白或含控制/零宽字符 (模型的 `TrackV3::validate` 不查空名 ⇒ 空名会静默落盘)"
            ), "field": field,
                "reason": "valueMustBeNonEmptyString",
                "received": text,));
    }
    Ok(text.to_owned())
}

/// 读一个**必填**的音轨类型名（取值与线协议逐字相同，⛔ 不发明拼写）。
fn read_required_track_kind(object: &Map<String, Value>, field: &str) -> Result<TrackKind, Fault> {
    let raw = object.get(field).ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`addTrack` 缺少 `{field}`：请给音轨类型，合法值 {}",
                TRACK_KINDS.join(" / ")
            ), "field": field,
                "reason": "missingTrackKind",
                "expected": "音轨类型名",
                "allowed": TRACK_KINDS.to_vec(),
                "hint": "`trackKind` 是必填项：Midi（MIDI 轨）/ Audio（音频轨）/ AuxReturn（辅助返回轨）/ Master（主总线轨）",)
    })?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })?;
    match text {
        "Midi" => Ok(TrackKind::Midi),
        "Audio" => Ok(TrackKind::Audio),
        "AuxReturn" => Ok(TrackKind::AuxReturn),
        "Master" => Ok(TrackKind::Master),
        other => Err(fault_json!(invalid_param, format!(
                "`{field}` 不是规范的音轨类型: {other} \
                 (规范名与线协议逐字相同: Midi / Audio / AuxReturn / Master)"
            ), "field": field,
                "reason": "unknownTrackKind",
                "received": other,
                "allowed": TRACK_KINDS.to_vec(),)),
    }
}

/// 解析 `addTrack` 的载荷（`name` / `trackKind` 必填；`trackId` **可选**）⇒ 一条
fn parse_new_track(
    object: &Map<String, Value>,
    batch_index: usize,
) -> Result<(TrackV3, Option<usize>), Fault> {
    reject_add_track_fields(object)?;
    let track_id = read_optional_add_track_id(object, batch_index)?;
    let name = validate_display_name(
        read_required_non_empty_string(object, ADD_TRACK_NAME_FIELD)?,
        ADD_TRACK_NAME_FIELD,
        "track name",
    )?;
    reject_name_too_long(&name, ADD_TRACK_NAME_FIELD, "track name")?;
    let kind = read_required_track_kind(object, ADD_TRACK_KIND_FIELD)?;
    let derived_id_from_batch = track_id.is_none().then_some(batch_index);
    Ok((
        TrackV3 {
            id: track_id.unwrap_or_default(),
            name,
            kind,
            ..TrackV3::default()
        },
        derived_id_from_batch,
    ))
}

/// 读 `addTrack` 的**可选** `ops[].trackId`；错误点名 `ops[i]` 与期望形态。
fn read_optional_add_track_id(
    object: &Map<String, Value>,
    batch_index: usize,
) -> Result<Option<EntityId>, Fault> {
    let value = some_or_return!(object.get(ADD_TRACK_TRACK_FIELD), Ok(None));
    let field = format!("ops[{batch_index}].{}", ADD_TRACK_TRACK_FIELD);
    let text = value.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {value}"), "field": field,
                "reason": "addTrackIdMustBeString",
                "opIndex": batch_index,
                "expected": "26 字符 Crockford Base32 ULID 字符串",
                "hint": "省略 `ops[i].trackId` 可由服务端确定性派生；显式给出时必须是字符串",)
    })?;
    EntityId::from_str(text).map(Some).map_err(|error| {
        fault_json!(invalid_param, format!(
                "`{field}` 不是合法 ULID: {error} \
                 (期望 26 字符 Crockford Base32 ULID; 省略该键则由服务端确定性派生)"
            ), "field": field,
                "reason": "invalidAddTrackId",
                "opIndex": batch_index,
                "received": text,
                "expected": "26 字符 Crockford Base32 ULID",
                "hint": "显式身份必须是 26 字符 ULID；不确定身份时省略 `ops[i].trackId`，服务端会在成功回执里点名派生出的 `createdTrackIds[]`",)
    })
}

/// 拒绝 `insertDevice` 操作对象里 [`INSERT_DEVICE_FIELDS`] 之外的键。
fn reject_insert_device_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !INSERT_DEVICE_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`{INSERT_DEVICE_KIND}` 操作里有不支持的键: {} \
             (支持集合只有 {INSERT_DEVICE_FIELDS:?})",
            unknown.join(", ")
        ), "reason": "unknownInsertDeviceField",
            "unsupportedFields": unknown,
            "supportedInsertDeviceFields": INSERT_DEVICE_FIELDS,
            "hint": "目标音轨在操作对象自带的 `trackId` 上; 设备定义在 `device` 对象里 \
                     (字段集合见 `supportedDeviceFields`); `slotIndex` 可省 (缺省 = 追加到链尾)",
            "supportedDeviceFields": DEVICE_FIELDS,))
}

/// 把 `device` 载荷对象解析成 [`DeviceDefinition`]。
#[allow(clippy::too_many_arguments)]
fn derived_device_id(
    track_id: &EntityId,
    name: &str,
    kind: &DeviceKind,
    bypassed: bool,
    latency_samples: u32,
    params: &[ParameterValue],
    batch_index: usize,
    salt: u64,
) -> EntityId {
    let params_json = serde_json::to_string(params).unwrap_or_default();
    deterministic_id(&format!(
        "insert-device:{track}:{kind:?}:{name}:{bypassed}:{latency}:{params_json}:{batch_index}:{salt}",
        track = track_id.to_canonical_string(),
        latency = latency_samples,
    ))
}

/// 给一台内部效果设备的参数表补齐整组参数集（T-FIX-2020453）：已存
/// 参数所代表的每个器件组，未实例化的参数按契约缺省（引擎回退值）
/// 追加在表尾，既有下标不动。`extra_group` 是 `setParam` 点名参数的
/// 所属组（存量子集设备补写时整组补齐）。返回补齐后的完整参数表。
fn backfilled_device_params(
    params: &[ParameterValue],
    extra_group: Option<&'static crate::effect_params::EffectGroup>,
) -> Vec<ParameterValue> {
    let existing: Vec<&str> = params.iter().map(|param| param.name.as_str()).collect();
    let mut out = params.to_vec();
    for spec in crate::effect_params::missing_group_params(&existing, extra_group) {
        out.push(ParameterValue {
            name: spec.name.to_owned(),
            #[allow(clippy::cast_possible_truncation)]
            value: spec.default as f32,
            unit: (!spec.unit.is_empty()).then(|| spec.unit.to_owned()),
            param_id: None,
        });
    }
    out
}

fn parse_device(
    payload: &Map<String, Value>,
    track_id: &EntityId,
    batch_index: usize,
) -> Result<(DeviceDefinition, bool), Fault> {
    let mut unknown: Vec<&str> = payload
        .keys()
        .map(String::as_str)
        .filter(|key| !DEVICE_FIELDS.contains(key))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(fault_json!(invalid_param, format!(
                "`{DEVICE_PAYLOAD_FIELD}` 里有不支持的键: {} \
                 (支持集合只有 {DEVICE_FIELDS:?})",
                unknown.join(", ")
            ), "reason": "unknownDeviceField",
                "unsupportedFields": unknown,
                "supportedDeviceFields": DEVICE_FIELDS,
                "hint": "字段名用工具面的 camelCase (`deviceId` / `latencySamples`) —— \
                         `.yeban` 容器里的 `project.json` 用模型 serde 的 snake_case \
                         (`latency_samples`), 两者不是同一份拼写",));
    }
    let explicit_id = match payload.get(DEVICE_ID_FIELD) {
        None => None,
        Some(_) => Some(read_id(payload, DEVICE_ID_FIELD)?),
    };
    let name = match payload.get("name") {
        // T-66: creation shares the setDeviceName guard — empty,
        // whitespace-only, control/zero-width names reject loudly instead
        // of persisting verbatim.
        Some(Value::String(text)) => {
            validate_display_name(text.clone(), "device.name", "device name")?
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`device.name` 必须是字符串, 实际收到 {other}"
            )));
        }
        None => return Err(missing("device.name", "非空字符串")),
    };
    reject_name_too_long(
        &name,
        &format!("{DEVICE_PAYLOAD_FIELD}.name"),
        "device name",
    )?;
    let kind = {
        let raw = payload.get("kind").ok_or_else(|| {
            fault_json!(
                invalid_param,
                "missing required field `device.kind`",
                "field": "device.kind",
                "reason": "missingDeviceKind",
                "supportedDeviceKinds": DEVICE_KINDS,
                "example": serde_json::json!({
                    "kind": "insertDevice",
                    "trackId": "<ULID>",
                    "device": {
                        "name": "EQ",
                        "kind": "InternalEffect",
                        "bypassed": false,
                        "params": [{"name": "eq_low_gain", "value": 3.0}]
                    }
                }),
            )
        })?;
        let text = raw.as_str().ok_or_else(|| {
            Fault::invalid_param_msg(format!(
                "`device.kind` 必须是字符串, 实际收到 {}",
                bounded_value_echo(raw)
            ))
        })?;
        match text {
            "InternalInstrument" => DeviceKind::InternalInstrument,
            "InternalEffect" => DeviceKind::InternalEffect,
            "ExternalInstrument" => DeviceKind::ExternalInstrument,
            "ExternalEffect" => DeviceKind::ExternalEffect,
            other => {
                return Err(fault_json!(
                    invalid_param,
                    format!("unknown `device.kind`: `{}`", bounded_echo(other)),
                    "reason": "unknownDeviceKind",
                    "supportedDeviceKinds": DEVICE_KINDS,
                    "example": serde_json::json!({
                        "kind": "insertDevice",
                        "trackId": "<ULID>",
                        "device": {
                            "name": "EQ",
                            "kind": "InternalEffect",
                            "bypassed": false,
                            "params": [{"name": "eq_low_gain", "value": 3.0}]
                        }
                    }),
                ));
            }
        }
    };
    let bypassed = match payload.get("bypassed") {
        None => false,
        Some(raw) => raw.as_bool().ok_or_else(|| {
            Fault::invalid_param_msg(format!("`device.bypassed` must be a boolean, got {raw}"))
        })?,
    };
    let latency_samples = match payload.get("latencySamples") {
        None => 0_u32,
        Some(raw) => {
            let number = raw.as_u64().ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`device.latencySamples` must be a non-negative integer, got {raw}"
                ))
            })?;
            let max_latency = yeban_model::project::MAX_DEVICE_LATENCY_SAMPLES;
            if number > u64::from(max_latency) {
                return Err(fault_json!(
                    out_of_range,
                    format!("`device.latencySamples` out of range: {number} not in 0..={max_latency}"),
                    "field": "device.latencySamples",
                    "reason": "latencyOutOfRange",
                    "value": number,
                    "max": max_latency,
                ));
            }
            number as u32
        }
    };
    let params = match payload.get("params") {
        None => Vec::new(),
        Some(raw) => {
            let items = raw.as_array().ok_or_else(|| {
                fault_json!(
                    invalid_param,
                    format!("`device.params` must be an array of {{name, value, unit?}}, got {raw}"),
                    "field": "device.params",
                    "reason": "deviceParamsMustBeArray",
                    "example": serde_json::json!([{"name": "eq_low_gain", "value": 3.0}]),
                )
            })?;
            if items.len() > MAX_DEVICE_PARAMS {
                return Err(fault_json!(
                    out_of_range,
                    format!(
                        "`device.params` 条数 {} 超过上限 {MAX_DEVICE_PARAMS}：整批拒绝、未做任何修改；请只写引擎消费的参数名（见 yeban_list_instruments 的 effectParams）",
                        items.len()
                    ),
                    "field": "device.params",
                    "reason": "deviceParamsTooMany",
                    "count": items.len(),
                    "maxParams": MAX_DEVICE_PARAMS,
                ));
            }
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                parsed.push(parse_device_param(item)?);
            }
            // ISS-MY9VVKH9-C2C327: 同一设备内重名参数此前原样存入，之后
            // 所有按名面（setParam/automation）都硬失败且生效值不披露。
            // 创建步响亮拒绝（大小写不敏感；别名与规范名同指一参数也算重名）。
            {
                let mut seen: std::collections::BTreeMap<String, String> =
                    std::collections::BTreeMap::new();
                for param in &parsed {
                    let key = crate::effect_params::recognise(&param.name)
                        .map(|(_, spec)| spec.name.to_owned())
                        .unwrap_or_else(|| param.name.to_ascii_lowercase());
                    if let Some(first) = seen.get(&key) {
                        return Err(fault_json!(invalid_param, format!(
                                "`device.params` 里参数 `{}` 重复出现（先以 `{first}` 写入）:                                  同一设备内参数名必须唯一，否则按名寻址无法定到唯一一个",
                                param.name
                            ), "field": "device.params",
                            "reason": "duplicateDeviceParam",
                            "paramName": param.name,
                            "hint": "每个参数名只写一条；要改值就改那一条的 value",));
                    }
                    seen.insert(key, param.name.clone());
                }
            }
            parsed
        }
    };
    if kind == DeviceKind::InternalInstrument {
        reject_instrument_effect_only_params(&params)?;
    } else {
        reject_misspelled_effect_params(&name, &params)?;
    }
    // T-FIX-2020453：内部效果设备插入即带整组参数集（与 GUI 一键插入
    // 同口径），未写参数按契约缺省补齐，事后 setParam 按名可达；
    // 外部插件参数表归插件自己，不补。
    let params = if kind == DeviceKind::InternalEffect {
        backfilled_device_params(&params, None)
    } else {
        params
    };
    let derive_device_id = explicit_id.is_none();
    let id = explicit_id.unwrap_or_else(|| {
        derived_device_id(
            track_id,
            &name,
            &kind,
            bypassed,
            latency_samples,
            &params,
            batch_index,
            0,
        )
    });
    let device = DeviceDefinition {
        id,
        name,
        kind,
        bypassed,
        params,
        latency_samples,
        plugin: None,
        ir_asset: None,
    };
    reject_incomplete_drum_note_map(&device)?;
    reject_drum_note_map_collision(&device.params, None)?;
    Ok((device, derive_device_id))
}

/// 拒绝"鼓机键位写了但没写全"的内置乐器设备（**P2-3**）。
fn reject_incomplete_drum_note_map(device: &DeviceDefinition) -> Result<(), Fault> {
    let missing = some_or_return!(yeban_model::drums::incomplete_drum_note_map(device), Ok(()));
    let present: Vec<&'static str> = yeban_model::drums::DRUM_NOTE_NAMES
        .iter()
        .copied()
        .filter(|name| !missing.contains(name))
        .collect();
    Err(fault_json!(invalid_param, format!(
            "`device.params` 的鼓机键位映射不完整（设备 `{}`）: 缺 {}。\
             引擎只在五个键位名 {} 全部写出且取值有限时才把一台 \
             `InternalInstrument` 识别为鼓机；缺一个 ⇒ 整台设备不被识别、\
             该轨改走复音合成器 ⇒ 渲染成功但鼓机不出声。\
             请补全缺的键位，或把已写的 `*_note` 名字全部删掉\
             （一个都不写 = 普通复音合成器，不受本闸门影响）。",
            device.name,
            missing.join(", "),
            yeban_model::drums::DRUM_NOTE_NAMES.join(", "),
        ), "reason": "incompleteDrumNoteMap",
            "deviceName": device.name,
            "missingNoteNames": missing,
            "presentNoteNames": present,
            "hint": "五个键位名 kick_note / snare_note / closed_hat_note / open_hat_note / \
                     clap_note 必须全写且取值有限，缺哪个就在 missingNoteNames 里点名哪个；\
                     只写一部分会被本闸门拒绝，一个都不写则按普通复音合成器处理",))
}

fn drum_note_param_canonical_name(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if let Some(slot) = yeban_model::drums::note_slot(&lower) {
        Some(yeban_model::drums::DRUM_NOTE_NAMES[slot])
    } else {
        yeban_model::drums::extra_note_slot(&lower)
            .map(|slot| yeban_model::drums::DRUM_EXTRA_NOTE_NAMES[slot])
    }
}

/// 鼓机键位映射撞键校验：两个不同键位名落到同一 MIDI 音符会静默丢掉一件。
fn reject_drum_note_map_collision(
    params: &[ParameterValue],
    skip_index: Option<usize>,
) -> Result<(), Fault> {
    let mut used: std::collections::BTreeMap<u8, (&'static str, String)> =
        std::collections::BTreeMap::new();
    for (index, param) in params.iter().enumerate() {
        if skip_index == Some(index) {
            continue;
        }
        let Some(canonical) = drum_note_param_canonical_name(&param.name) else {
            continue;
        };
        let note = yeban_model::drums::note_from_f32(param.value).ok_or_else(|| {
            fault_json!(invalid_param, format!(
                    "鼓机键位 `{}` 的值必须是 0..=127 的整数 MIDI 音符，实际收到 {}",
                    param.name, param.value
                ), "reason": "invalidDrumNoteKey",
                    "paramName": param.name,
                    "received": f64::from(param.value),)
        })?;
        if let Some((previous_name, previous_spelling)) = used.get(&note) {
            return Err(fault_json!(invalid_param, format!(
                    "鼓机键位撞键: `{}`（{}）与 `{}`（{}）都映射到 MIDI 音符 {}，会静默丢掉一件",
                    previous_spelling, previous_name, param.name, canonical, note
                ), "reason": "drumNoteMapCollision",
                    "note": note,
                    "params": [previous_name, canonical],
                    "received": [
                        serde_json::json!({ "name": previous_spelling, "canonical": previous_name, "note": note }),
                        serde_json::json!({ "name": param.name, "canonical": canonical, "note": note }),
                    ],
                    "hint": "给每个鼓件分配不同的整数 MIDI 音符（0..=127），再重试插入；不要依赖覆盖顺序",));
        }
        used.insert(note, (canonical, param.name.clone()));
    }
    Ok(())
}

/// Reject ANY unrecognised parameter name on built-in `InternalEffect` devices
/// at parse time (with Levenshtein + token-overlap suggestions and vocabulary hint).
fn reject_misspelled_effect_params(
    device_name: &str,
    params: &[ParameterValue],
) -> Result<(), Fault> {
    let mut unrecognised: Vec<(&str, Vec<crate::effect_params::SimilarSpelling>)> = Vec::new();
    for param in params {
        if crate::effect_params::recognise(&param.name).is_some() {
            continue;
        }
        let similar = crate::effect_params::similar_spellings(&param.name);
        unrecognised.push((param.name.as_str(), similar));
    }
    if unrecognised.is_empty() {
        return Ok(());
    }
    let requested: Vec<&str> = unrecognised.iter().map(|(name, _)| *name).collect();
    // 有界回显（T-FIX-2020737）：名字/条数都不随输入线性放大，
    // 截断时以 *Total / *Truncated 披露总数。
    let advice: Vec<String> = unrecognised
        .iter()
        .filter_map(|(name, similar)| {
            let best = similar.first()?;
            Some(format!(
                "did you mean `{}` for `{}` (distance {})",
                best.canonical,
                bounded_echo(name),
                best.distance
            ))
        })
        .take(MAX_ECHO_LIST_ITEMS)
        .collect();
    let suggestions_total: usize = unrecognised.iter().map(|(_, similar)| similar.len()).sum();
    let suggestions: Vec<Value> = unrecognised
        .iter()
        .flat_map(|(name, similar)| similar.iter().map(move |spelling| spelling.to_value(name)))
        .take(MAX_ECHO_LIST_ITEMS)
        .collect();
    let advice_clause = if advice.is_empty() {
        String::new()
    } else {
        format!(" Suggestions: {}.", advice.join("; "))
    };
    Err(fault_json!(invalid_param, format!(
            "`device.params` contains unrecognised effect parameter name(s) on device `{}`: {}.{advice_clause} \
             Call `yeban_list_instruments(includeEffectParams: true)` to discover the canonical parameter vocabulary.",
            bounded_echo(device_name),
            bounded_echo_text(&requested),
        ), "reason": "unknownEffectParam",
            "deviceName": bounded_echo(device_name),
            "unrecognisedParams": bounded_echo_items(&requested),
            "unrecognisedParamsTotal": requested.len(),
            "unrecognisedParamsTruncated": requested.len() > MAX_ECHO_LIST_ITEMS,
            "suggestions": suggestions,
            "suggestionsTotal": suggestions_total,
            "suggestionsTruncated": suggestions_total > MAX_ECHO_LIST_ITEMS,
            "hint": "Call `yeban_list_instruments(includeEffectParams: true)` (optionally filtered by `effectGroup`) for all valid parameter names, units, and ranges.",))
}

/// 内置合成器（InternalInstrument）引擎消费参数的合法值域。
/// 返回 `(min, max, must_be_integer)`；引擎对这些参数做静默钳制/取整，
/// 写入侧在此统一响亮拒绝，与 `cutoff_hz` 等已登记效果参数同口径。
pub(crate) fn builtin_instrument_param_range(name: &str) -> Option<(f64, f64, bool)> {
    let lower = name.to_ascii_lowercase();
    let (min, max, integer) = match lower.as_str() {
        "cutoff_hz" | "cutoff" => (20.0, 20_000.0, false),
        "resonance" | "res" => (0.0, 1.0, false),
        "drive" => (0.0, 1.0, false),
        "osc1_wave" | "osc2_wave" => (0.0, 8.0, true),
        "osc1_level" | "osc2_level" => (0.0, 1.0, false),
        "osc1_detune_cents" | "osc2_detune_cents" => (-4_800.0, 4_800.0, false),
        "attack_s" | "decay_s" | "release_s" => (0.0, 60.0, false),
        "sustain" => (0.0, 1.0, false),
        "lfo_wave" => (0.0, 3.0, true),
        "lfo_rate_hz" => (0.0, 100.0, false),
        "lfo_depth" => (0.0, 1_200.0, false),
        "lfo_target" => (0.0, 2.0, true),
        "filter_env_attack_s" | "filter_env_decay_s" | "filter_env_release_s" => (0.0, 60.0, false),
        "filter_env_sustain" => (0.0, 1.0, false),
        "filter_env_depth" => (0.0, 4.0, false),
        "glide_s" | "portamento_s" => (0.0, 10.0, false),
        "fm_amount" => (0.0, 8.0, false),
        "fm_ratio" => (0.5, 16.0, false),
        "vel_to_cutoff" => (0.0, 4.0, false),
        "key_track" => (0.0, 1.0, false),
        "kick_decay_s"
        | "snare_tone_decay_s"
        | "snare_noise_decay_s"
        | "hihat_closed_decay_s"
        | "hihat_open_decay_s"
        | "clap_burst_decay_s"
        | "clap_decay_s"
        | "tom_decay_s"
        | "rim_decay_s"
        | "shaker_decay_s"
        | "cowbell_decay_s"
        | "crash_decay_s"
        | "ride_decay_s"
        | "bass808_decay_s" => (0.0001, 8.0, false),
        "clap_burst_spacing_s" => (0.001, 0.2, false),
        "folk_preset" | "folk_morph_target" => (
            0.0,
            (yeban_model::builtin_instrument::FOLK_PRESET_NAMES.len() - 1) as f64,
            true,
        ),
        "folk_morph" | "modal_morph" | "synth_morph" => (0.0, 1.0, false),
        "folk_brightness"
        | "folk_warmth"
        | "folk_expressiveness"
        | "folk_air_rosin"
        | "timbre_brightness"
        | "timbre_warmth"
        | "timbre_hardness"
        | "timbre_decay"
        | "timbre_punch"
        | "timbre_motion" => (-1.0, 1.0, false),
        "modal_preset" | "modal_morph_target" => (
            0.0,
            (yeban_model::builtin_instrument::MODAL_PRESET_NAMES.len() - 1) as f64,
            true,
        ),
        "synth_preset" | "synth_morph_target" => (
            0.0,
            (yeban_model::builtin_instrument::SYNTH_PRESET_NAMES.len() - 1) as f64,
            true,
        ),
        _ if yeban_model::drums::note_slot(lower.as_str()).is_some()
            || yeban_model::drums::extra_note_slot(lower.as_str()).is_some() =>
        {
            (0.0, 127.0, true)
        }
        _ => return None,
    };
    Some((min, max, integer))
}

/// 内置合成器只消费 `CONSUMED_INSTRUMENT_PARAMS`；把通道条/效果器别名写进乐器会静默惰性，
/// 在这里响亮拒绝并点名对应的乐器侧正确名。
fn reject_instrument_effect_only_params(params: &[ParameterValue]) -> Result<(), Fault> {
    for param in params {
        let lower = param.name.to_ascii_lowercase();
        let (reason, hint) = match lower.as_str() {
            "filter_slope" | "lp_slope" => (
                "instrumentFilterSlopeUnsupported",
                "内置合成器只有固定四阶 24 dB/oct 低通，没有 filter_slope 档位；要 12 dB/oct 请用通道条低通或插入滤波器，乐器侧只支持 cutoff_hz/resonance/drive",
            ),
            "filter_resonance" => (
                "instrumentParamAliasUnsupported",
                "内置合成器只认 `resonance`（别名 `res`）；`filter_resonance` 只在通道条滤波器组生效，写进乐器会被引擎忽略",
            ),
            "filter_drive" => (
                "instrumentParamAliasUnsupported",
                "内置合成器只认 `drive`；`filter_drive` 只在通道条滤波器组生效，写进乐器会被引擎忽略",
            ),
            _ => continue,
        };
        return Err(fault_json!(invalid_param, format!(
                "内置合成器参数 `{}` 不会被引擎消费（{}），已拒绝以免静默惰性",
                param.name, reason
            ), "reason": reason,
                "paramName": param.name,
                "hint": hint,));
    }
    Ok(())
}

/// DeviceParam 自动化点值的统一校验入口：内置合成器范围/整数约束 + 离散档位约束。
/// 中间值（如枚举下标 0.5）必须响亮拒绝，不做静默量化。
pub(crate) fn validate_device_param_value(name: &str, value: f32) -> Result<(), Fault> {
    validate_builtin_instrument_param(name, value)?;
    validate_discrete_effect_param(name, value)
}

fn validate_builtin_instrument_param(name: &str, value: f32) -> Result<(), Fault> {
    let Some((min, max, integer)) = builtin_instrument_param_range(name) else {
        return Ok(());
    };
    let value_f64 = f64::from(value);
    let valid =
        value.is_finite() && (min..=max).contains(&value_f64) && (!integer || value.fract() == 0.0);
    if valid {
        return Ok(());
    }
    Err(fault_json!(invalid_param, format!(
            "内置合成器参数 `{name}` 超出合法范围 {min}..={max}{}，实际收到 {value}",
            if integer { "（必须是整数）" } else { "" }
        ), "reason": "deviceParamOutOfRange",
            "paramName": name,
            "min": min,
            "max": max,
            "received": value_f64,
            "integerOnly": integer,
            "hint": if integer {
                "该参数是枚举下标（整数）: osc1_wave/osc2_wave 0..=8 (0 hollow,1 organ,2 vocal,3 metallic,4 glass,5 sine,6 saw,7 square,8 triangle); lfo_wave 0..=3 (0正弦,1三角,2方波,3锯齿); lfo_target 0..=2 (0 Pitch,1 Amplitude,2 Cutoff)"
            } else {
                "把值改到合法范围内再重试"
            },))
}

/// 工程里任意命名空间是否已经占用该 EntityId（跨轨/片段/音符/设备/摆放/
/// 段落/场景/标记/路由边/自动化点）。
fn entity_id_used_in_any_namespace(project: &YebanProjectV1, id: EntityId) -> bool {
    if project.id == id {
        return true;
    }
    if project.tracks.contains_key(&id)
        || project.clip_pool.contains_key(&id)
        || project.sections.contains_key(&id)
        || project.scenes.contains_key(&id)
        || project.take_groups.contains_key(&id)
        || project.routing_graph.edges.contains_key(&id)
        || project.markers.iter().any(|marker| marker.id == id)
    {
        return true;
    }
    for entry in project.clip_pool.values() {
        if let ClipContent::Midi { notes } = &entry.content
            && notes.contains_key(&id)
        {
            return true;
        }
    }
    for track in project.tracks.values() {
        if track.devices.iter().any(|device| device.id == id) || track.clips.contains_key(&id) {
            return true;
        }
        for chain in &track.lane_chains {
            if chain.devices.iter().any(|device| device.id == id) {
                return true;
            }
        }
        for lane in track.automation_lanes.values() {
            if lane.points.contains_key(&id) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn entity_id_used_with_index(
    project: &YebanProjectV1,
    id: EntityId,
    index: Option<&std::collections::HashSet<EntityId>>,
) -> bool {
    match index {
        Some(index) => index.contains(&id),
        None => entity_id_used_in_any_namespace(project, id),
    }
}

pub(crate) fn collect_all_entity_ids(
    project: &YebanProjectV1,
) -> std::collections::HashSet<EntityId> {
    let mut ids = std::collections::HashSet::with_capacity(
        project.tracks.len() * 4 + project.clip_pool.len() * 16 + 32,
    );
    if !project.id.is_nil() {
        ids.insert(project.id);
    }
    ids.extend(project.tracks.keys().copied());
    ids.extend(project.sections.keys().copied());
    ids.extend(project.scenes.keys().copied());
    ids.extend(project.clip_pool.keys().copied());
    ids.extend(project.routing_graph.edges.keys().copied());
    ids.extend(project.routing_graph.nodes.iter().copied());
    ids.extend(project.take_groups.keys().copied());
    for marker in &project.markers {
        ids.insert(marker.id);
    }
    for entry in project.clip_pool.values() {
        if let ClipContent::Midi { notes } = &entry.content {
            ids.extend(notes.keys().copied());
        }
    }
    for track in project.tracks.values() {
        ids.extend(track.clips.keys().copied());
        for device in &track.devices {
            ids.insert(device.id);
        }
        for chain in &track.lane_chains {
            for device in &chain.devices {
                ids.insert(device.id);
            }
        }
        for lane in track.automation_lanes.values() {
            ids.extend(lane.points.keys().copied());
        }
    }
    ids
}

/// 占用该身份的实体是否由同一次调用先创建（批前工程里不存在、批内模拟
/// 工程里已存在）。只在错误路径上查批前工程，成功路径零成本。
/// `initial` 为 `None` 时调用方查的本就是批前工程，占用者必然既存。
fn holder_created_in_same_call(initial: Option<&YebanProjectV1>, id: EntityId) -> bool {
    initial.is_some_and(|initial| !entity_id_used_in_any_namespace(initial, id))
}

fn holder_origin_name(same_call: bool) -> &'static str {
    if same_call { "sameCall" } else { "preExisting" }
}

/// 身份碰撞报文：占用者来源必须如实区分——同批先创建的实体不能说成
/// 「工程里别的实体占用」，否则调用方会去工程里找一个不存在的占用者。
/// `note_index` 在场时点名 `notes[i]` 元素（`addNotes`/`addChord`）。
fn entity_id_collision_fault(
    id: EntityId,
    field: &'static str,
    kind: &'static str,
    same_call: bool,
    note_index: Option<usize>,
) -> Fault {
    let subject = match note_index {
        Some(index) => format!("`notes[{index}]` 的身份 {id}"),
        None => format!("身份 {id}"),
    };
    let message = if same_call {
        format!(
            "{subject} 已在同一次调用里被先前的操作占用（{kind} 必须全工程唯一；\
             占用者是同批先创建的实体，不是调用前就存在的）"
        )
    } else {
        format!("{subject} 已被工程里别的实体占用（{kind} 必须全工程唯一）")
    };
    let mut fault = fault_json!(conflict, message, "reason": "entityIdCollision",
    "field": field,
    "entityKind": kind,
    "entityId": id.to_canonical_string(),
    "holderOrigin": holder_origin_name(same_call),
    "hint": if same_call {
        "同批里这个身份只能用一次：改掉后出现的那一处，或合并两处操作；\
         不要去工程里找占用者，它是本次调用先创建的"
    } else {
        "换一个未被任何轨/片段/音符/设备/摆放/段落/场景/路由边使用的 26 字符 ULID；\
         省略身份让服务端派生"
    });
    if let Some(index) = note_index
        && let Fault::Domain {
            data: Some(Value::Object(obj)),
            ..
        } = &mut fault
    {
        obj.insert("noteIndex".to_owned(), Value::from(index));
    }
    fault
}

fn reject_cross_namespace_collision(
    project: &YebanProjectV1,
    initial: Option<&YebanProjectV1>,
    id: EntityId,
    field: &'static str,
    kind: &'static str,
    note_index: Option<usize>,
) -> Result<(), Fault> {
    if !entity_id_used_in_any_namespace(project, id) {
        return Ok(());
    }
    Err(entity_id_collision_fault(
        id,
        field,
        kind,
        holder_created_in_same_call(initial, id),
        note_index,
    ))
}

fn reject_cross_namespace_collision_with_index(
    project: &YebanProjectV1,
    id: EntityId,
    field: &'static str,
    kind: &'static str,
    index: Option<&std::collections::HashSet<EntityId>>,
) -> Result<(), Fault> {
    if !entity_id_used_with_index(project, id, index) {
        return Ok(());
    }
    Err(entity_id_collision_fault(id, field, kind, false, None))
}

/// 离散档位类效果参数：中间值会被引擎静默量化/取整，写入侧拒绝而不是假装生效。
fn validate_discrete_effect_param(name: &str, value: f32) -> Result<(), Fault> {
    let Some((_, spec)) = crate::effect_params::recognise(name) else {
        return Ok(());
    };
    let invalid = match spec.name {
        "reverb_kind" | "amp_cab_model" | "mb_solo_band" | "mb_sc_band_mask" | "exc_oversample"
        | "conv_ir_preset" | "noise_seed" | "tape_seed" | "conv_ir_seed" => value.fract() != 0.0,
        "filter_slope" | "strip_width_slope" => !matches!(value, 12.0 | 24.0),
        "sample_delay_samples" => value.fract() != 0.0,
        "vocal_shifter_formant_link" => !matches!(value, 0.0 | 1.0),
        "gate_mode" => !matches!(value, 0.0 | 1.0 | 2.0),
        "eq_enabled"
        | "filter_enabled"
        | "compressor_enabled"
        | "delay_sync_enabled"
        | "vocal_rider_enabled"
        | "rider_enabled"
        | "deesser_listen"
        | "limiter_true_peak" => !matches!(value, 0.0 | 1.0),
        "delay_sync_dotted" => !matches!(value, 0.0 | 1.0 | 2.0 | 3.0),
        "delay_sync_num" | "delay_sync_den" => value.fract() != 0.0,
        "eq_low_ms" | "eq_mid_ms" | "eq_mid2_ms" | "eq_mid3_ms" | "eq_mid4_ms" | "eq_high_ms" => {
            value.fract() != 0.0
        }
        _ => false,
    };
    if !invalid {
        return Ok(());
    }
    Err(fault_json!(
        invalid_param,
        format!(
            "设备参数 `{}` 只接受离散档位值，实际收到 {value}（不做静默量化/取整）",
            spec.name
        ),
        "field": "value",
        "paramName": spec.name,
        "received": f64::from(value),
        "reason": "deviceParamOutOfRange",
        "hint": match spec.name {
            "reverb_kind" => "reverb_kind 只接受整数档位 0=Room / 1=Plate / 2=Hall / 3=Spring / 4=Fdn / 5=Shimmer",
            "amp_cab_model" => "amp_cab_model 只接受整数档位 0..=5，不要给小数箱体型号",
            "mb_solo_band" => "mb_solo_band 只接受整数档位 0..=3，不要给小数频段",
            "mb_sc_band_mask" => "mb_sc_band_mask 是整数位掩码 0..=7，不要给小数掩码",
            "exc_oversample" => "exc_oversample 只接受整数档位 0=1x / 1=2x / 2=4x",
            "filter_slope" | "strip_width_slope" => "斜率只接受 12 或 24 (dB/oct)",
            "sample_delay_samples" => "采样延迟必须是整数采样",
            "vocal_shifter_formant_link" => "共振峰联动只接受 0（独立）或 1（随音高联动），不要给中间小数",
            "gate_mode" => "gate_mode 只接受 0=Gate / 1=Expander / 2=Ducker，不要给小数档位",
            "eq_enabled" | "filter_enabled" | "compressor_enabled" | "delay_sync_enabled"
            | "vocal_rider_enabled" | "rider_enabled" | "deesser_listen"
            | "limiter_true_peak" => {
                "布尔开关只接受 0（关）或 1（开），不要给中间小数"
            }
            "delay_sync_dotted" => {
                "delay_sync_dotted accepts 0 (straight x1.0), 1 (dotted x1.5), 2 (double-dotted x1.75), or 3 (triplet x2/3)"
            }
            "delay_sync_num" | "delay_sync_den" => "同步分子/分母必须是整数，小数不会被静默取整",
            "eq_low_ms" | "eq_mid_ms" | "eq_mid2_ms" | "eq_mid3_ms" | "eq_mid4_ms" | "eq_high_ms" => {
                "EQ 中段切换只接受整数档位 0/1/2"
            }
            _ => "改用合法离散档位值",
        },
    ))
}

/// 解析 `device.params[]` 的一个元素。
fn parse_device_param(item: &Value) -> Result<ParameterValue, Fault> {
    let object = item.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`device.params` 的元素必须是对象, 实际收到 {item}"))
    })?;
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !DEVICE_PARAM_FIELDS.contains(key))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(fault_json!(invalid_param, format!(
                "`device.params` 的元素里有不支持的键: {} \
                 (支持集合只有 {DEVICE_PARAM_FIELDS:?})",
                unknown.join(", ")
            ), "reason": "unknownDeviceParamField",
                "unsupportedFields": unknown,
                "supportedDeviceParamFields": DEVICE_PARAM_FIELDS,
                "hint": "参数只认 `name` / `value` / `unit`; `unit` 可省 (缺省 = 无量纲)",));
    }
    let name = {
        let raw = object
            .get("name")
            .ok_or_else(|| missing("device.params[].name", "字符串"))?;
        raw.as_str()
            .ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`device.params[].name` 必须是字符串, 实际收到 {raw}"
                ))
            })?
            .to_owned()
    };
    let value = if let Some((_, spec)) = crate::effect_params::recognise(&name) {
        read_bounded_f32(object, "value", spec.min, spec.max, "deviceParamOutOfRange")?
    } else {
        read_number(object, "value")?
    };
    validate_builtin_instrument_param(&name, value)?;
    validate_discrete_effect_param(&name, value)?;
    let unit = match object.get("unit") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`device.params[].unit` 必须是字符串或 null, 实际收到 {other}"
            )));
        }
    };
    // ISS-MY9SGEVT-AAE0F6: unit 是此前唯一无校验的字符串字段——错单位、
    // 控制字符、5000 字符原样落盘并跨 save/reload 持久。已识别效果参数
    // 的 unit 必须与目录规范单位一致（省略/null 放行，读回给规范值）；
    // 未识别名字限长且拒控制字符。
    if let Some(unit) = &unit {
        if let Some((_, spec)) = crate::effect_params::recognise(&name) {
            if unit != spec.unit {
                return Err(fault_json!(invalid_param, format!(
                        "设备参数 `{}` 的 `unit` 与目录规范单位不一致: 实际收到 {unit:?},                          规范单位是 {:?}（省略 `unit` 即用规范单位）",
                        spec.name, spec.unit
                    ), "field": "device.params[].unit",
                    "reason": "deviceParamUnitMismatch",
                    "paramName": spec.name,
                    "received": unit,
                    "expectedUnit": spec.unit,
                    "hint": "把 `unit` 改成 expectedUnit，或直接省略 `unit` 键",));
            }
        } else if unit.chars().count() > MAX_DEVICE_PARAM_UNIT_CHARS
            || unit.chars().any(char::is_control)
        {
            return Err(fault_json!(invalid_param, format!(
                    "设备参数 `{name}` 的 `unit` 不合法: 最长 {MAX_DEVICE_PARAM_UNIT_CHARS}                      字符且不得含控制字符, 实际收到 {} 字符",
                    unit.chars().count()
                ), "field": "device.params[].unit",
                "reason": "deviceParamUnitInvalid",
                "paramName": name,
                "receivedLength": unit.chars().count(),
                "maxUnitChars": MAX_DEVICE_PARAM_UNIT_CHARS,
                "hint": "单位是短标签（如 dB / Hz / s）；不需要时省略 `unit` 键",));
        }
    }
    Ok(ParameterValue {
        name,
        value,
        unit,
        param_id: None,
    })
}

/// 读一个**可选**的非负整数（缺省 = 保留现值）。
fn read_optional_index(value: &Value, field: &str) -> Result<u64, Fault> {
    let number = value.as_u64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{SECTION_PAYLOAD_FIELD}.{field}` 必须是非负整数, 实际收到 {value}"), "field": format!("{SECTION_PAYLOAD_FIELD}.{field}"),
                "reason": "sectionTickMustBeUnsignedInteger",
                "received": value,)
    })?;
    let max = yeban_model::project::MAX_TIMELINE_TICK;
    if number > max {
        return Err(fault_json!(out_of_range, format!(
                "`{SECTION_PAYLOAD_FIELD}.{field}` 越界: {number} 不在 0..={max}"
            ), "field": format!("{SECTION_PAYLOAD_FIELD}.{field}"),
                "reason": "sectionTickOutOfRange",
                "received": number,
                "min": 0,
                "max": max,));
    }
    Ok(number)
}

/// 解析 `setSection` 载荷的四个属性覆盖（照 [`parse_scene_patch`] 的形状）。
fn parse_section_patch(payload: &Map<String, Value>) -> Result<SectionPatch, Fault> {
    let name = match payload.get(SECTION_NAME_FIELD) {
        None => None,
        Some(value) => {
            let name = read_non_empty_string(
                SECTION_PAYLOAD_FIELD,
                value,
                SECTION_NAME_FIELD,
                "sectionNameMustBeNonEmptyString",
            )?;
            let name = validate_display_name(
                name,
                &format!("{SECTION_PAYLOAD_FIELD}.{SECTION_NAME_FIELD}"),
                "section name",
            )?;
            reject_name_too_long(
                &name,
                &format!("{SECTION_PAYLOAD_FIELD}.{SECTION_NAME_FIELD}"),
                "section name",
            )?;
            Some(name)
        }
    };
    let start_tick = match payload.get(SECTION_START_FIELD) {
        None => None,
        Some(value) => Some(read_optional_index(value, SECTION_START_FIELD)?),
    };
    let end_tick = match payload.get(SECTION_END_FIELD) {
        None => None,
        Some(value) => Some(read_optional_index(value, SECTION_END_FIELD)?),
    };
    let color = match payload.get(SECTION_COLOR_FIELD) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(read_hex_color(
            SECTION_PAYLOAD_FIELD,
            value,
            SECTION_COLOR_FIELD,
            "sectionColorMustBeHexColor",
        )?)),
    };
    Ok(SectionPatch {
        name,
        start_tick,
        end_tick,
        color,
    })
}

/// 拒绝 `setScene` 的 `scene` **载荷对象**里 [`SET_SCENE_FIELDS`] 之外的键。
fn reject_set_scene_fields(payload: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = payload
        .keys()
        .map(String::as_str)
        .filter(|key| !SET_SCENE_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`{SET_SCENE_KIND}` 的 `{SCENE_PAYLOAD_FIELD}` 对象里有不支持的键: {} \
             (支持集合只有 {SET_SCENE_FIELDS:?})",
            unknown.join(", ")
        ), "reason": "unknownSetSceneField",
            "unsupportedFields": unknown,
            "supportedSetSceneFields": SET_SCENE_FIELDS,
            "hint": "场景身份取自 `yeban_query_project` 的 `entities[]` 里 \
                     `kind == \"scene\"` 的条目; 撤销载荷 `oldScene` 由服务端从当前文档读 \
                     (不接受调用方声明)",))
}

/// 解析 `setScene` 的 `scene` 对象里的三个**属性**键（寻址与 `create` 由调用处读）。
fn parse_scene_patch(payload: &Map<String, Value>) -> Result<ScenePatch, Fault> {
    let name = match payload.get(SCENE_NAME_FIELD) {
        None => None,
        Some(value) => {
            let name = read_non_empty_string(
                SCENE_PAYLOAD_FIELD,
                value,
                SCENE_NAME_FIELD,
                "sceneNameMustBeNonEmptyString",
            )?;
            let name = validate_display_name(
                name,
                &format!("{SCENE_PAYLOAD_FIELD}.{SCENE_NAME_FIELD}"),
                "scene name",
            )?;
            reject_name_too_long(
                &name,
                &format!("{SCENE_PAYLOAD_FIELD}.{SCENE_NAME_FIELD}"),
                "scene name",
            )?;
            Some(name)
        }
    };
    let tempo = match payload.get(SCENE_TEMPO_FIELD) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(value.as_f64().ok_or_else(|| {
            fault_json!(invalid_param, format!(
                    "`{SCENE_PAYLOAD_FIELD}.{SCENE_TEMPO_FIELD}` 必须是数字或 null, \
                     实际收到 {value}"
                ), "field": format!("{SCENE_PAYLOAD_FIELD}.{SCENE_TEMPO_FIELD}"),
                    "reason": "sceneTempoMustBeNumberOrNull",
                    "received": value,)
        })?)),
    };
    let color = match payload.get(SCENE_COLOR_FIELD) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(read_hex_color(
            SCENE_PAYLOAD_FIELD,
            value,
            SCENE_COLOR_FIELD,
            "sceneColorMustBeHexColor",
        )?)),
    };
    Ok(ScenePatch { name, tempo, color })
}

/// 读一个**十六进制色标**键：非空字符串且须合显示侧同一解析口径
/// （[`yeban_model::color::parse_hex_color`]，可选 `#` + 3/6 位十六进制），
/// 非法值响亮拒绝——不得写入后再由显示侧静默回退。
fn read_hex_color(
    payload_field: &str,
    value: &Value,
    field: &str,
    reason: &str,
) -> Result<String, Fault> {
    let text = read_non_empty_string(payload_field, value, field, reason)?;
    let Some(parsed) = yeban_model::color::parse_hex_color(&text) else {
        return Err(fault_json!(invalid_param, format!(
                "`{payload_field}.{field}` 不是合法色标: {text:?} \
                 (合法写法: 可选 `#` + 3/6 位十六进制, 如 `#RGB` 或 `#RRGGBB`)"
            ), "field": format!("{payload_field}.{field}"),
                "reason": reason,
                "received": text,));
    };
    // 归一化为规范 `#RRGGBB`（大写），避免 #ABC / #aabbcc 各自成为不同历史取值。
    Ok(parsed.to_hex())
}

/// 读一个**必须是非空字符串**的文本键。
fn read_non_empty_string(
    payload_field: &str,
    value: &Value,
    field: &str,
    reason: &str,
) -> Result<String, Fault> {
    let text = value.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`{payload_field}.{field}` 必须是字符串, 实际收到 {value} \
                 (模型的 `SceneV3` / `SectionV3` 对文本字段没有校验, \
                 因此本层不接受 null 或别的类型)"
            ), "field": format!("{payload_field}.{field}"),
                "reason": format!("{reason}MustBeString"),
                "received": value,)
    })?;
    if text.trim().is_empty() || text.chars().any(is_invisible_or_control) {
        return Err(
            fault_json!(invalid_param, format!("`{payload_field}.{field}` 不得为空串、纯空白或含控制/零宽字符"), "field": format!("{payload_field}.{field}"),
                "reason": reason,),
        );
    }
    Ok(text.to_owned())
}

/// 采样器路径上限（Unicode 码点）：足够容纳合法的绝对/相对 SFZ 路径，
/// 同时拒绝 5000 字符这类无界输入。
const MAX_SAMPLER_PATH_CHARS: usize = 1024;

/// 采样器路径统一格式守卫（`seed.sampler` 与 `setTrackSampler` 共用）：
/// 非空、有可见基字、无控制/零宽字符、长度有界、不含 `..` 路径穿越分量。
pub(crate) fn validate_sampler_path(
    field: &str,
    text: &str,
    reason: &str,
) -> Result<String, Fault> {
    if !has_visible_base(text) || text.chars().any(is_invisible_or_control) {
        return Err(fault_json!(
            invalid_param,
            format!(
                "`{field}` 不得为空串、纯空白、含控制/零宽字符，或只含无可渲染基字的组合标记"
            ),
            "field": field,
            "reason": reason,
        ));
    }
    let actual_length = text.chars().count();
    if actual_length > MAX_SAMPLER_PATH_CHARS {
        return Err(fault_json!(
            invalid_param,
            format!(
                "`{field}` 过长：{actual_length} 个 Unicode 码点，超过上限 {MAX_SAMPLER_PATH_CHARS}"
            ),
            "field": field,
            "reason": "samplerPathTooLong",
            "maxLength": MAX_SAMPLER_PATH_CHARS,
            "actualLength": actual_length,
        ));
    }
    if text.split(['/', '\\']).any(|segment| segment == "..")
        || std::path::Path::new(text)
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(fault_json!(
            invalid_param,
            format!("`{field}` 不得包含 `..` 路径穿越分量"),
            "field": field,
            "reason": "samplerPathTraversal",
        ));
    }
    Ok(text.to_owned())
}

fn read_sampler_path_string(
    payload_field: &str,
    value: &Value,
    field: &str,
    reason: &str,
) -> Result<String, Fault> {
    let text = read_non_empty_string(payload_field, value, field, reason)?;
    validate_sampler_path(&format!("{payload_field}.{field}"), &text, reason)
}

/// 读一个**可选**布尔键（`None` = 缺省；给出 `null` / 数字 / 字符串一律响亮失败）。
fn read_optional_object_bool(
    owner: &str,
    payload: &Map<String, Value>,
    field: &str,
) -> Result<Option<bool>, Fault> {
    match payload.get(field) {
        None => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(|| {
            fault_json!(invalid_param, format!("`{owner}.{field}` 必须是布尔, 实际收到 {}", bounded_value_echo(value)), "field": format!("{owner}.{field}"),
                    "reason": "valueMustBeBoolean",
                    "received": value,)
        }),
    }
}

/// 读场景对象上的**可选**布尔键（`scene.{field}`）。
fn read_optional_scene_bool(
    payload: &Map<String, Value>,
    field: &str,
) -> Result<Option<bool>, Fault> {
    read_optional_object_bool(SCENE_PAYLOAD_FIELD, payload, field)
}

/// 读 `setRoutingGain` 的目标增益（`ops[].value`，数字**或** `null`）。
fn read_routing_gain(object: &Map<String, Value>) -> Result<Option<f32>, Fault> {
    let raw = object
        .get(SET_ROUTING_GAIN_VALUE_FIELD)
        .ok_or_else(|| missing(SET_ROUTING_GAIN_VALUE_FIELD, "数字或 null"))?;
    if raw.is_null() {
        return Ok(None);
    }
    read_bounded_f32(
        object,
        SET_ROUTING_GAIN_VALUE_FIELD,
        f64::from(yeban_model::automation::NOMINAL_GAIN_MIN_DB),
        f64::from(yeban_model::automation::NOMINAL_GAIN_MAX_DB),
        "gainOutOfRange",
    )
    .map(Some)
}

/// 读 `setParam` 的量：绝对 `value` 与相对 `delta` **恰好二选一**
/// （T-FIX-2020347）。同给或都不给都响亮拒绝并点名两键，绝不静默取一侧；
/// 返回 `(量, 是否相对增量)`。
fn parse_set_param_amount(object: &Map<String, Value>) -> Result<(f32, bool), Fault> {
    match (
        object.contains_key(SET_PARAM_VALUE_FIELD),
        object.contains_key(SET_PARAM_DELTA_FIELD),
    ) {
        (true, false) => Ok((read_number(object, SET_PARAM_VALUE_FIELD)?, false)),
        (false, true) => Ok((read_number(object, SET_PARAM_DELTA_FIELD)?, true)),
        (true, true) => Err(fault_json!(invalid_param, format!(
            "`{SET_PARAM_KIND}` 的 `{SET_PARAM_VALUE_FIELD}`（绝对值）与 `{SET_PARAM_DELTA_FIELD}`（相对增量）互斥，只能给一个"
        ), "field": SET_PARAM_DELTA_FIELD,
            "reason": "setParamValueDeltaAmbiguous",
            "fields": [SET_PARAM_VALUE_FIELD, SET_PARAM_DELTA_FIELD],
            "hint": "写绝对值只给 `value`；按当前值逐实例增减只给 `delta`")),
        (false, false) => Err(fault_json!(invalid_param, format!(
            "`{SET_PARAM_KIND}` 必须给 `{SET_PARAM_VALUE_FIELD}`（绝对值）或 `{SET_PARAM_DELTA_FIELD}`（相对增量）之一"
        ), "field": SET_PARAM_VALUE_FIELD,
            "reason": "setParamValueOrDeltaRequired",
            "fields": [SET_PARAM_VALUE_FIELD, SET_PARAM_DELTA_FIELD],
            "hint": "写绝对值给 `value`；按当前值逐实例增减给 `delta`")),
    }
}

/// 读 `setParam` 的可选 `paramName`（缺键 = `None`；给了必须是字符串）。
fn read_optional_param_name(object: &Map<String, Value>) -> Result<Option<String>, Fault> {
    let raw = some_or_return!(object.get(SET_PARAM_PARAM_NAME_FIELD), Ok(None));
    raw.as_str()
        .map(|text| Some(text.to_owned()))
        .ok_or_else(|| {
            fault_json!(invalid_param, format!("`{SET_PARAM_PARAM_NAME_FIELD}` 必须是字符串, 实际收到 {raw}"), "field": SET_PARAM_PARAM_NAME_FIELD,
                    "reason": "paramNameMustBeString",
                    "received": raw,)
        })
}

/// 解析 `setParam` 的 `lane`（只认 [`StaticLane::NAMES`]）。
fn parse_static_lane(object: &Map<String, Value>) -> Result<StaticLane, Fault> {
    let raw = object.get(SET_PARAM_LANE_FIELD).ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`setParam` 缺少 `{}`：可写目标只有 {}",
                SET_PARAM_LANE_FIELD,
                StaticLane::NAMES.join(" / ")
            ), "field": SET_PARAM_LANE_FIELD,
                "reason": "missingField",
                "expected": "one of StaticLane names",
                "allowed": StaticLane::NAMES,
                "hint": "`lane` 是必填项：TrackVolume（轨音量）/ TrackPan（轨声相）/ DeviceParam（设备参数；另需 slotIndex 或 deviceId 寻址设备，及 paramIndex 或 paramName）",)
    })?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{SET_PARAM_LANE_FIELD}` 必须是字符串, 实际收到 {raw}"), "field": SET_PARAM_LANE_FIELD,
                "reason": "laneMustBeString",
                "allowed": StaticLane::NAMES,)
    })?;
    let kind = some_or_return!(
        LaneKind::parse(text),
        Err(
            fault_json!(invalid_param, format!("未知静态目标 `{text}`"), "field": SET_PARAM_LANE_FIELD,
                "reason": "unknownStaticLane",
                "received": text,
                "allowed": StaticLane::NAMES,
                "note": "只接受 project.json 的规范变体名 (不接受 trackVolume 这类别名)",)
        )
    );
    match kind {
        LaneKind::TrackVolume | LaneKind::TrackPan => {
            // 设备寻址键打在轨级目标上此前被静默忽略（T-FIX-2020348）：
            // 响亮拒绝并点名多余键，不静默丢弃。
            let stray: Vec<&str> = [
                SET_PARAM_SLOT_FIELD,
                DEVICE_ID_FIELD,
                SET_PARAM_PARAM_FIELD,
                SET_PARAM_PARAM_NAME_FIELD,
            ]
            .into_iter()
            .filter(|field| object.contains_key(*field))
            .collect();
            if !stray.is_empty() {
                return Err(fault_json!(invalid_param, format!(
                        "`setParam` 目标 `{text}` 是音轨级静态值，不接受设备寻址键 {}；\
                         设备参数请用 `lane: \"DeviceParam\"`",
                        stray.join(", ")
                    ), "field": stray[0],
                        "reason": "deviceAddressNotApplicable",
                        "unsupportedFields": stray,
                        "lane": text,));
            }
            Ok(if kind == LaneKind::TrackVolume {
                StaticLane::TrackVolume
            } else {
                StaticLane::TrackPan
            })
        }
        LaneKind::DeviceParam => Ok(StaticLane::DeviceParam {
            slot_index: if object.contains_key(SET_PARAM_SLOT_FIELD) {
                Some(read_usize(object, SET_PARAM_SLOT_FIELD)?)
            } else {
                None
            },
            device_id: read_optional_id(object, DEVICE_ID_FIELD)?,
            param_index: if object.contains_key(SET_PARAM_PARAM_FIELD) {
                Some(read_usize(object, SET_PARAM_PARAM_FIELD)?)
            } else if object.contains_key(SET_PARAM_PARAM_NAME_FIELD) {
                None
            } else {
                return Err(missing(SET_PARAM_PARAM_FIELD, "非负整数"));
            },
            param_name: read_optional_param_name(object)?,
        }),
        LaneKind::SendGain => Err(
            fault_json!(invalid_param, "`setParam` 不接受目标 `SendGain`: `SendGain` 的取值是 `Option<f32>` \
             (`None` = 单位增益), `Op::SetParam` 明文拒绝它; 发送增益必须走 `Op::SetRoutingGain`", "field": SET_PARAM_LANE_FIELD,
                "reason": "staticLaneNotApplicable",
                "received": kind.as_str(),
                "allowed": StaticLane::NAMES,),
        ),
        LaneKind::Macro => Err(fault_json!(invalid_param, format!(
                "`{SET_PARAM_KIND}` 不接受目标 `{}`: 本形态写音轨静态音量/声相与设备参数; \
                 宏的静态写入在工具面没有通路",
                kind.as_str()
            ), "field": SET_PARAM_LANE_FIELD,
                "reason": "staticLaneNotApplicable",
                "received": kind.as_str(),
                "allowed": StaticLane::NAMES,)),
        LaneKind::MidiCc => Err(fault_json!(invalid_param, format!(
                "`{SET_PARAM_KIND}` 不接受目标 `{}`: `MidiCc` 没有静态参数可写 \
                 (它的值就是泳道曲线本身); 控制器自动化走 `yeban_edit_automation` 的 `MidiCc` 泳道",
                kind.as_str()
            ), "field": SET_PARAM_LANE_FIELD,
                "reason": "staticLaneNotApplicable",
                "received": kind.as_str(),
                "allowed": StaticLane::NAMES,)),
    }
}

/// 把 `setParam` 的设备参数寻址**交给 render 的唯一解析入口**，并把它回答的三种
fn resolve_set_param_device(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: Option<usize>,
    device_id: Option<EntityId>,
    param_index: Option<usize>,
    param_name: Option<&str>,
) -> Result<(StaticLane, String, Option<Vec<ParameterValue>>), Fault> {
    // T-FIX-2020348：先把 deviceId 稳定身份（或 slotIndex）解析成当前
    // 槽位。insertDevice/moveDevice 后槽位会漂移，排队中的 slotIndex
    // 写入会静默改指；deviceId 形态按身份命中，同给不一致或身份不存在
    // 一律响亮拒绝，绝不静默回退槽位。
    let track_text = track_id.to_canonical_string();
    let slot_index = match (slot_index, device_id) {
        (None, None) => {
            return Err(fault_json!(invalid_param, format!(
                    "`{SET_PARAM_KIND}` 的 `DeviceParam` 缺少设备寻址：给 `{DEVICE_ID_FIELD}` \
                     （稳定身份，推荐）或 `{SET_PARAM_SLOT_FIELD}`（当前槽位）二选一，\
                     同给须指向同一台设备"
                ), "field": DEVICE_ID_FIELD,
                    "reason": "deviceAddressRequired",
                    "addressFields": [DEVICE_ID_FIELD, SET_PARAM_SLOT_FIELD],
                    "trackId": track_text,));
        }
        (Some(slot), None) => slot,
        (slot, Some(id)) => {
            let track = project.track(&track_id).map_err(|_| {
                fault_json!(entity_not_found, format!("`{SET_PARAM_KIND}` 的设备参数寻址失败: 音轨 {track_text} 不存在"), "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出",
                    "reason": "trackNotFound",
                    "trackId": track_text,)
            })?;
            let found = track.devices.iter().position(|device| device.id == id);
            let Some(found_slot) = found else {
                return Err(fault_json!(entity_not_found, format!(
                        "`{SET_PARAM_KIND}` 的设备身份 {id} 不在音轨 {track_text} 的设备链里；\
                         不回退到槽位寻址（槽位漂移会静默改指）"
                    ), "field": DEVICE_ID_FIELD,
                        "reason": "deviceNotFound",
                        "deviceId": id.to_canonical_string(),
                        "trackId": track_text,
                        "hint": "`yeban_query_project` 的 `project.tracks.<trackId>.devices[].id` 逐槽报出设备身份，数组下标即槽位",));
            };
            if let Some(given_slot) = slot
                && given_slot != found_slot
            {
                let actual = track.devices.get(given_slot).map(|device| device.id);
                return Err(fault_json!(invalid_param, format!(
                        "`{SET_PARAM_KIND}` 的 `{DEVICE_ID_FIELD}` {id} 在音轨 {track_text} \
                         的第 {found_slot} 槽，与同给的 `{SET_PARAM_SLOT_FIELD}` {given_slot} \
                         不一致（该槽现为 {}）；二选一或改成一致后再写",
                        actual.map_or_else(|| "空槽".to_owned(), |actual| actual.to_string())
                    ), "field": DEVICE_ID_FIELD,
                        "reason": "deviceIdSlotMismatch",
                        "deviceId": id.to_canonical_string(),
                        "deviceSlotIndex": found_slot,
                        "slotIndex": given_slot,
                        "actualDeviceId": actual.map(|actual| actual.to_canonical_string()),
                        "trackId": track_text,));
            }
            found_slot
        }
    };
    // T-FIX-2020453：存量子集设备补写。按名点到一个引擎已知、但这台
    // 内部效果设备尚未实例化的参数时，整组补齐参数集（目标参数随后
    // 由编译层写值），不再寻址失败逼删设备重建。未知名字仍走下面的
    // 响亮拒绝并列 availableParamNames；同给 paramIndex 时不补写
    // （下标与名字必须指向同一已存参数，口径不变）。
    if param_index.is_none()
        && let Some(name) = param_name
        && let Some((group, spec)) = crate::effect_params::recognise(name)
        && let Ok(track) = project.track(&track_id)
        && let Some(device) = track.devices.get(slot_index)
        && device.kind == DeviceKind::InternalEffect
        && !device.params.iter().any(|param| {
            crate::effect_params::recognise(&param.name).is_some_and(|(known_group, known)| {
                known_group.id == group.id && known.name == spec.name
            })
        })
    {
        let expanded = backfilled_device_params(&device.params, Some(group));
        let index = expanded
            .iter()
            .position(|param| param.name == spec.name)
            .expect("补齐后的参数表必然含目标参数");
        return Ok((
            StaticLane::DeviceParam {
                slot_index: Some(slot_index),
                device_id: Some(device.id),
                param_index: Some(index),
                param_name: None,
            },
            spec.name.to_owned(),
            Some(expanded),
        ));
    }
    let param_index = match (param_index, param_name) {
        (Some(index), None) => index,
        _ => {
            super::automation::resolve_device_param_address(
                project,
                track_id,
                slot_index,
                param_index,
                param_name,
            )?
            .0
        }
    };
    let resolved = match resolve_device_param(project, track_id, slot_index, param_index) {
        Ok(resolved) => resolved,
        Err(reason) => {
            return Err(match reason {
                UnresolvedReason::TrackNotFound => {
                    fault_json!(entity_not_found, format!("`{SET_PARAM_KIND}` 的设备参数寻址失败: 音轨 {track_text} 不存在"), "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出",
                        "reason": "trackNotFound",
                        "trackId": track_text,)
                }
                UnresolvedReason::SlotOutOfRange => fault_json!(out_of_range, format!(
                        "`{SET_PARAM_KIND}` 的设备参数寻址越界: 音轨 {track_text} 的第 \
                         {slot_index} 槽不存在"
                    ), "field": SET_PARAM_SLOT_FIELD,
                        "reason": "slotOutOfRange",
                        "trackId": track_text,
                        "slotIndex": slot_index,
                        "paramIndex": param_index,),
                UnresolvedReason::ParamIndexOutOfRange => fault_json!(out_of_range, format!(
                        "`{SET_PARAM_KIND}` 的设备参数寻址越界: 音轨 {track_text} 第 \
                         {slot_index} 槽的设备没有第 {param_index} 个参数"
                    ), "field": SET_PARAM_PARAM_FIELD,
                        "reason": "paramIndexOutOfRange",
                        "trackId": track_text,
                        "slotIndex": slot_index,
                        "paramIndex": param_index,),
            });
        }
    };
    if let Some(reason) = resolved.unresolved_reason() {
        return Err(fault_json!(invalid_param, format!(
                "`{SET_PARAM_KIND}` 不接受设备参数 `{}` (设备 {}): 该名字不在离线渲染器\
                 消费的参数名白名单里, 写进去导出的声音不会变",
                resolved.param_name,
                resolved.device_id.to_canonical_string()
            ), "field": SET_PARAM_PARAM_FIELD,
                "reason": reason,
                "trackId": track_text,
                "slotIndex": slot_index,
                "paramIndex": param_index,
                "deviceId": resolved.device_id.to_canonical_string(),
                "paramName": resolved.param_name,
                "hint": "参数名与单位见 `insertDevice` 的 `device.params.items`; \
                         大小写不敏感, 但必须是渲染器真的消费的名字",));
    }
    let resolved_param_name = resolved.param_name.clone();
    Ok((
        StaticLane::DeviceParam {
            slot_index: Some(slot_index),
            device_id: Some(resolved.device_id),
            param_index: Some(param_index),
            param_name: None,
        },
        resolved_param_name,
        None,
    ))
}

/// 读一个**音轨开关**的目标态（`ops[].value` 或其读回键别名，只收 JSON 布尔）。
fn parse_track_flag_value(
    object: &Map<String, Value>,
    index: usize,
    kind: &str,
    alias: &str,
) -> Result<bool, Fault> {
    reject_track_flag_fields(object, index, kind, alias)?;
    let canonical = object.get(TRACK_FLAG_VALUE_FIELD);
    let aliased = object.get(alias);
    let (field, raw) = match (canonical, aliased) {
        (Some(_), Some(_)) => {
            return Err(fault_json!(invalid_param, format!(
                    "`ops[{index}]` 的 `{kind}` 同时给了 `{TRACK_FLAG_VALUE_FIELD}` 与读回键 \
                     `{alias}`；同一开关只能给一个（两种写法等价，留一个即可）"
                ), "reason": "unknownFlagField",
                    "unsupportedFields": [alias],
                    "supportedFlagFields": track_flag_fields(alias),
                    "hint": format!(
                        "`{TRACK_FLAG_VALUE_FIELD}` 与 `{alias}` 二选一；照 query 回读抄 `{alias}`，\
                         或用规范名 `{TRACK_FLAG_VALUE_FIELD}`"
                    ),));
        }
        (Some(raw), None) => (TRACK_FLAG_VALUE_FIELD, raw),
        (None, Some(raw)) => (alias, raw),
        (None, None) => {
            return Err(fault_json!(invalid_param, format!(
                    "`ops[{index}]` 的 `{kind}` 缺少布尔值：写规范键 `{TRACK_FLAG_VALUE_FIELD}`，\
                     或照 query 回读抄 `{alias}`"
                ), "reason": "missingField",
                    "field": TRACK_FLAG_VALUE_FIELD,));
        }
    };
    raw.as_bool().ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`ops[{index}]` 的 `{kind}.{field}` 必须是布尔, 实际收到 {} \
                 (开关不做真假值强转: `1` / `\"true\"` 都不是布尔)",
                bounded_value_echo(raw)
            ), "field": field,
                "reason": "valueMustBeBoolean",
                "received": raw,)
    })
}

/// 某个开关 `kind` 允许出现的全部键（基础三键 + 自己的读回键别名）。
fn track_flag_fields(alias: &str) -> Vec<&str> {
    let mut fields = TRACK_FLAG_FIELDS.to_vec();
    fields.push(alias);
    fields
}

/// 拒绝开关对象里 [`TRACK_FLAG_FIELDS`] 与读回键 `alias` 之外的键。
fn reject_track_flag_fields(
    object: &Map<String, Value>,
    index: usize,
    kind: &str,
    alias: &str,
) -> Result<(), Fault> {
    let supported = track_flag_fields(alias);
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !supported.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`ops[{index}]` 的 `{kind}` 音轨开关操作里有不支持的键: {} \
             (支持集合只有 {supported:?})",
            unknown.join(", ")
        ), "reason": "unknownFlagField",
            "unsupportedFields": unknown,
            "supportedFlagFields": supported,
            "hint": format!(
                "目标音轨是 ops[].trackId (逐条点名) 或工具顶层的 `trackId` (缺省回退); \
                 开关值写 `{TRACK_FLAG_VALUE_FIELD}`，也可照 query 回读抄 `{alias}`"
            ),))
}

/// 拒绝 `setTransportConfig` 里 [`TRANSPORT_CONFIG_FIELDS`] 之外的键。
fn reject_transport_config_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !TRANSPORT_CONFIG_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "走带配置操作里有不支持的键: {} (支持集合只有 {TRANSPORT_CONFIG_FIELDS:?})",
            bounded_echo_text(&unknown)
        ), "reason": "unknownTransportConfigField",
            "unsupportedFields": bounded_echo_items(&unknown),
            "supportedTransportConfigFields": TRANSPORT_CONFIG_FIELDS,))
}

/// 读一个**必填**布尔（⛔ 不做真假值强转：`1` / `"true"` 都不是布尔）。
fn read_required_bool(object: &Map<String, Value>, field: &str) -> Result<bool, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "布尔"))?;
    raw.as_bool().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是布尔, 实际收到 {} (不做真假值强转)", bounded_value_echo(raw)), "field": field,
                "reason": "valueMustBeBoolean",
                "received": raw,)
    })
}

/// 读一个**可省略、值可为 `null`** 的非负整数三态（T-FIX-2020352）：
/// 缺键 = 外层 `None`（保留现值）；`null` = `Some(None)`（显式清除）；
/// 整数 = `Some(Some(v))`。非整数非 null 响亮拒绝。
fn read_optional_nullable_u64(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<Option<u64>>, Fault> {
    let Some(raw) = object.get(field) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(Some(None));
    }
    raw.as_u64().map(|v| Some(Some(v))).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是非负整数或 null（省略 = 保留现值）, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeUnsignedIntegerOrNull",
                "received": raw,)
    })
}

/// 读一个**必填**的非负整数（`u64` 全域）。
fn read_required_u64(object: &Map<String, Value>, field: &str) -> Result<u64, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "非负整数"))?;
    raw.as_u64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是非负整数, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeUnsignedInteger",
                "received": raw,)
    })
}

/// 读一个**必填**、下界为 1 的整数（`tick` 类的映射点用）。
fn read_required_u64_at_least_one(object: &Map<String, Value>, field: &str) -> Result<u64, Fault> {
    const EXPECTED: &str = "≥ 1";
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "≥ 1 的整数"))?;
    match raw.as_u64() {
        Some(number) if number >= 1 => Ok(number),
        Some(0) => Err(
            fault_json!(invalid_param, format!("`{field}` 必须是 {EXPECTED} 的整数, 实际收到 0"), "field": field,
                "reason": "tempoMapZeroTick",
                "tick": 0,
                "expected": EXPECTED,
                "received": 0,),
        ),
        Some(number) => Err(
            fault_json!(invalid_param, format!("`{field}` 必须是 {EXPECTED} 的整数, 实际收到 {number}"), "field": field,
                "reason": "valueMustBeUnsignedInteger",
                "expected": EXPECTED,
                "received": number,),
        ),
        None => Err(
            fault_json!(invalid_param, format!("`{field}` 必须是 {EXPECTED} 的整数, 实际收到 {raw}"), "field": field,
                "reason": "valueMustBeUnsignedInteger",
                "expected": EXPECTED,
                "received": raw,),
        ),
    }
}

/// 读一个**必填**的启动量化名（取值与线协议逐字相同，⛔ 不发明拼写）。
fn read_required_launch_quantization(
    object: &Map<String, Value>,
    field: &str,
) -> Result<LaunchQuantization, Fault> {
    let raw = object
        .get(field)
        .ok_or_else(|| missing(field, "启动量化名"))?;
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {}", bounded_value_echo(raw)), "field": field,
                "reason": "valueMustBeString",
                "received": raw,)
    })?;
    match text {
        "Off" => Ok(LaunchQuantization::Off),
        "Bar" => Ok(LaunchQuantization::Bar),
        "TwoBars" => Ok(LaunchQuantization::TwoBars),
        "FourBars" => Ok(LaunchQuantization::FourBars),
        "EightBars" => Ok(LaunchQuantization::EightBars),
        "HalfBeat" => Ok(LaunchQuantization::HalfBeat),
        "QuarterBeat" => Ok(LaunchQuantization::QuarterBeat),
        "EighthBeat" => Ok(LaunchQuantization::EighthBeat),
        "SixteenthBeat" => Ok(LaunchQuantization::SixteenthBeat),
        other => Err(fault_json!(invalid_param, format!(
                "`{field}` 不是规范的启动量化名: {}                  (规范名与线协议逐字相同: Off / Bar / TwoBars / FourBars / EightBars / HalfBeat / QuarterBeat / EighthBeat / SixteenthBeat)", bounded_echo(other)
            ), "field": field,
                "reason": "unknownLaunchQuantization",
                "received": other,
                "allowed": ["Off", "Bar", "TwoBars", "FourBars", "EightBars", "HalfBeat", "QuarterBeat", "EighthBeat", "SixteenthBeat"],)),
    }
}

/// 读 `countInBars`：域是 `0..=MAX_COUNT_IN_BARS`，越界**响亮拒绝**（不静默夹取）。
///
/// 域与界面 `next_count_in_bars`（`0 → 1 → 2 → 0`）及 `record_wav` 的预备拍数同源；
/// 判据常量取模型层 [`yeban_model::project::MAX_COUNT_IN_BARS`]，不在本层重写一份。
fn read_count_in_bars(object: &Map<String, Value>) -> Result<u8, Fault> {
    let max = yeban_model::project::MAX_COUNT_IN_BARS;
    let raw = object
        .get(TRANSPORT_COUNT_IN_FIELD)
        .ok_or_else(|| missing(TRANSPORT_COUNT_IN_FIELD, &format!("0..={max} 的整数")))?;
    let value = raw.as_u64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{TRANSPORT_COUNT_IN_FIELD}` 必须是 0..={max} 的整数, 实际收到 {}", bounded_value_echo(raw)), "field": TRANSPORT_COUNT_IN_FIELD,
                "reason": "valueMustBeUnsignedInteger",
                "received": raw,)
    })?;
    let value = u8::try_from(value).map_err(|_| {
        // ISS-MY6EXOF5-BB10C3: report exact raw u64 value when out of u8 range instead of saturating to 255.
        fault_json!(invalid_param, format!(
                "`{TRANSPORT_COUNT_IN_FIELD}` 超出允许范围 0..={max}: 实际收到 {value}                  (预备拍只数 0/1/2 小节, 与界面 `next_count_in_bars` 同域; 越界不会夹取, 请改在范围内)"
            ), "field": TRANSPORT_COUNT_IN_FIELD,
                "reason": "valueOutOfRange",
                "received": value,
                "min": 0,
                "max": max,)
    })?;
    if value > max {
        return Err(fault_json!(invalid_param, format!(
                "`{TRANSPORT_COUNT_IN_FIELD}` 超出允许范围 0..={max}: 实际收到 {value}                  (预备拍只数 0/1/2 小节, 与界面 `next_count_in_bars` 同域; 越界不会夹取, 请改在范围内)"
            ), "field": TRANSPORT_COUNT_IN_FIELD,
                "reason": "valueOutOfRange",
                "received": value,
                "min": 0,
                "max": max,));
    }
    Ok(value)
}

/// 解析 `setTransportConfig` 的载荷对象（三个字段**全部必填**）。
///
/// 载荷只含开关 / 预备拍 / 量化三个字段；其余字段一律由 [`compile`]
/// 从当前文档继承（见 `NoteOp::SetTransportConfig` 分支）：节拍器音量、
/// punch 区间、cycle 区间与保存的播放头都不会因改这三个字段被静默清掉。
fn parse_transport_config(
    object: &Map<String, Value>,
) -> Result<(TransportConfig, Option<u8>), Fault> {
    reject_transport_config_fields(object)?;
    let metronome_volume = match object.get(TRANSPORT_METRONOME_VOLUME_FIELD) {
        None => None,
        Some(value) => {
            let max = yeban_model::project::METRONOME_VOLUME_MAX;
            let number = value
                .as_u64()
                .and_then(|raw| u8::try_from(raw).ok())
                .filter(|raw| *raw <= max)
                .ok_or_else(|| {
                    fault_json!(invalid_param, format!(
                            "`{TRANSPORT_METRONOME_VOLUME_FIELD}` 必须是 0..={max} 的整数百分比, 实际收到 {}", bounded_value_echo(value)
                        ), "field": TRANSPORT_METRONOME_VOLUME_FIELD,
                            "reason": "metronomeVolumeOutOfRange",
                            "received": value,
                            "min": 0,
                            "max": max,)
                })?;
            Some(number)
        }
    };
    Ok((
        TransportConfig {
            metronome_enabled: read_required_bool(object, TRANSPORT_METRONOME_FIELD)?,
            metronome_volume: metronome_volume
                .unwrap_or(yeban_model::project::METRONOME_VOLUME_DEFAULT),
            count_in_bars: read_count_in_bars(object)?,
            launch_quantization: read_required_launch_quantization(object, TRANSPORT_LAUNCH_FIELD)?,
            punch_in_tick: None,
            punch_out_tick: None,
            cycle_start_tick: None,
            cycle_end_tick: None,
            // T-FIX-2020705：占位 false，提交时从当前文档继承（见上）。
            cycle_enabled: false,
            playhead_ticks: None,
        },
        metronome_volume,
    ))
}

/// 解析 `setAutomationLane` 的载荷对象（`ops[].lane`）。
fn parse_lane_edit(object: &Map<String, Value>) -> Result<LaneEdit, Fault> {
    let lane = object
        .get(SET_AUTOMATION_LANE_FIELD)
        .and_then(Value::as_object)
        .ok_or_else(|| missing(SET_AUTOMATION_LANE_FIELD, "对象"))?;
    reject_unknown_lane_fields(lane)?;
    let remove = read_optional_lane_bool(lane, LANE_REMOVE_FIELD)?.unwrap_or(false);
    let patch = parse_lane_patch(lane)?;
    if remove && !patch.is_empty() {
        return Err(
            fault_json!(invalid_param, "`remove: true` 与属性键 (readEnabled/writeMode/domain) 不能同给: \
             「把这条泳道取走」与「把它改成什么」是两件事", "field": LANE_REMOVE_FIELD,
                "reason": "removeTakesNoProperties",
                "properties": [
                    LANE_READ_ENABLED_FIELD,
                    LANE_WRITE_MODE_FIELD,
                    LANE_DOMAIN_FIELD,
                ],),
        );
    }
    let spec = LaneTargetSpec::parse(lane)?;
    Ok(LaneEdit {
        spec,
        change: if remove {
            LaneChange::Remove
        } else {
            LaneChange::Set(patch)
        },
    })
}
/// 拒绝 `ops[].lane` 对象里 [`SET_AUTOMATION_LANE_FIELDS`] 之外的键。
fn reject_unknown_lane_fields(lane: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = lane
        .keys()
        .map(String::as_str)
        .filter(|key| !SET_AUTOMATION_LANE_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`{SET_AUTOMATION_LANE_FIELD}` 里有不支持的键: {} \
             (支持集合: {SET_AUTOMATION_LANE_FIELDS:?})",
            bounded_echo_text(&unknown)
        ), "reason": "unknownLaneField",
            "unsupportedFields": bounded_echo_items(&unknown),
            "unsupportedFieldsTotal": unknown.len(),
            "unsupportedFieldsTruncated": unknown.len() > MAX_ECHO_LIST_ITEMS,
            "supportedLaneFields": SET_AUTOMATION_LANE_FIELDS,
            "hint": "属性名与 `yeban_edit_automation` 响应里的同名 \
                     (`readEnabled` / `writeMode` / `domain`), 不是 project.json 的 \
                     下划线写法",))
}

/// 解析 `removeAutomationPoint` 的载荷（`ops[].point`）。
fn parse_point_removal(
    object: &Map<String, Value>,
) -> Result<(LaneTargetSpec, PointAddress), Fault> {
    reject_point_removal_op_fields(object)?;
    let point = object
        .get(REMOVE_POINT_FIELD)
        .and_then(Value::as_object)
        .ok_or_else(|| missing(REMOVE_POINT_FIELD, "对象"))?;
    reject_point_fields(point)?;
    let spec = LaneTargetSpec::parse(point)?;
    let address = match (
        point.get(REMOVE_POINT_TICK_FIELD),
        point.get(REMOVE_POINT_ID_FIELD),
    ) {
        (Some(_), Some(_)) => {
            return Err(fault_json!(invalid_param, format!(
                    "`{REMOVE_POINT_TICK_FIELD}` 与 `{REMOVE_POINT_ID_FIELD}` 不能同给: \
                     要取走的是哪一个点必须**恰好**由其中一个决定"
                ), "field": format!("{REMOVE_POINT_FIELD}.{REMOVE_POINT_ID_FIELD}"),
                    "reason": "pointAddressIsAmbiguous",
                    "addressFields": [REMOVE_POINT_TICK_FIELD, REMOVE_POINT_ID_FIELD],));
        }
        (Some(_), None) => PointAddress::Tick(read_u64(point, REMOVE_POINT_TICK_FIELD)?),
        (None, Some(_)) => PointAddress::Id(read_id(point, REMOVE_POINT_ID_FIELD)?),
        (None, None) => {
            return Err(fault_json!(invalid_param, format!(
                    "必须给定 `{REMOVE_POINT_TICK_FIELD}` (文档里落在该 tick 的那个点) 或 \
                     `{REMOVE_POINT_ID_FIELD}` (点的显式身份), 二者恰好一个"
                ), "field": REMOVE_POINT_FIELD,
                    "reason": "pointAddressRequired",
                    "addressFields": [REMOVE_POINT_TICK_FIELD, REMOVE_POINT_ID_FIELD],));
        }
    };
    Ok((spec, address))
}

/// 拒绝 `removeAutomationPoint` 操作对象里 [`REMOVE_POINT_OP_FIELDS`] 之外的键。
fn reject_point_removal_op_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !REMOVE_POINT_OP_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(fault_json!(invalid_param, format!(
            "`{REMOVE_AUTOMATION_POINT_KIND}` 操作里有不支持的键: {} \
             (支持集合只有 {REMOVE_POINT_OP_FIELDS:?})",
            bounded_echo_text(&unknown)
        ), "reason": "unknownPointRemovalField",
            "unsupportedFields": bounded_echo_items(&unknown),
            "unsupportedFieldsTotal": unknown.len(),
            "unsupportedFieldsTruncated": unknown.len() > MAX_ECHO_LIST_ITEMS,
            "supportedPointRemovalFields": REMOVE_POINT_OP_FIELDS,
            "hint": format!(
                "点寻址在 `{REMOVE_POINT_FIELD}` 对象里 (`{REMOVE_POINT_TICK_FIELD}` 或 \
                 `{REMOVE_POINT_ID_FIELD}`); 目标音轨是工具顶层的 `trackId`"
            ),))
}

/// 拒绝 `ops[].point` 对象里 [`REMOVE_POINT_FIELDS`] 之外的键。
fn reject_point_fields(point: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = point
        .keys()
        .map(String::as_str)
        .filter(|key| !REMOVE_POINT_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let not_applicable: Vec<&str> = unknown
        .iter()
        .copied()
        .filter(|key| SET_AUTOMATION_LANE_FIELDS.contains(key))
        .collect();
    if !not_applicable.is_empty() {
        return Err(fault_json!(invalid_param, format!(
                "`{REMOVE_POINT_FIELD}` 里有本形态不适用的泳道属性键: {} \
                 (取走一个点不改泳道的读开关 / 写模式 / 取值域; 那些走 `{SET_AUTOMATION_LANE_KIND}`)",
                bounded_echo_text(&not_applicable)
            ), "reason": "lanePropertiesNotApplicableToPointRemoval",
                "unsupportedFields": bounded_echo_items(&not_applicable),
                "unsupportedFieldsTotal": not_applicable.len(),
                "unsupportedFieldsTruncated": not_applicable.len() > MAX_ECHO_LIST_ITEMS,
                "supportedPointFields": REMOVE_POINT_FIELDS,));
    }
    Err(fault_json!(invalid_param, format!(
            "`{REMOVE_POINT_FIELD}` 里有不支持的键: {} (支持集合: {REMOVE_POINT_FIELDS:?})",
            bounded_echo_text(&unknown)
        ), "reason": "unknownPointField",
            "unsupportedFields": bounded_echo_items(&unknown),
            "unsupportedFieldsTotal": unknown.len(),
            "unsupportedFieldsTruncated": unknown.len() > MAX_ECHO_LIST_ITEMS,
            "supportedPointFields": REMOVE_POINT_FIELDS,))
}

/// 解析三个**可选**属性键（缺省 = 保留现值）。
fn parse_lane_patch(lane: &Map<String, Value>) -> Result<LanePatch, Fault> {
    let domain = match lane.get(LANE_DOMAIN_FIELD) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(parse_lane_domain(value)?)),
    };
    Ok(LanePatch {
        read_enabled: read_optional_lane_bool(lane, LANE_READ_ENABLED_FIELD)?,
        write_mode: read_optional_write_mode(lane)?,
        domain,
    })
}

/// 读一个**可选**布尔键（`None` = 缺省；给出 `null` / 数字 / 字符串一律响亮失败）。
fn read_optional_lane_bool(lane: &Map<String, Value>, field: &str) -> Result<Option<bool>, Fault> {
    match lane.get(field) {
        None => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(|| {
            fault_json!(invalid_param, format!("`{field}` 必须是布尔, 实际收到 {}", bounded_value_echo(value)), "field": format!("{SET_AUTOMATION_LANE_FIELD}.{field}"),
                    "reason": "valueMustBeBoolean",
                    "received": value,)
        }),
    }
}

/// 读**可选**写模式（`None` = 缺省）。只认 [`LANE_WRITE_MODES`] 里的规范名。
fn read_optional_write_mode(
    lane: &Map<String, Value>,
) -> Result<Option<AutomationWriteMode>, Fault> {
    let raw = some_or_return!(lane.get(LANE_WRITE_MODE_FIELD), Ok(None));
    let text = raw.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{LANE_WRITE_MODE_FIELD}` 必须是字符串, 实际收到 {}", bounded_value_echo(raw)), "field": format!("{SET_AUTOMATION_LANE_FIELD}.{LANE_WRITE_MODE_FIELD}"),
                "reason": "writeModeMustBeString",
                "allowed": LANE_WRITE_MODES,)
    })?;
    let mode = parse_lane_write_mode(text).ok_or_else(|| {
        fault_json!(invalid_param, format!("未知写模式 `{}`", bounded_echo(text)), "field": format!("{SET_AUTOMATION_LANE_FIELD}.{LANE_WRITE_MODE_FIELD}"),
                "reason": "unknownWriteMode",
                "received": bounded_echo(text),
                "allowed": LANE_WRITE_MODES,)
    })?;
    Ok(Some(mode))
}

/// 读取值域覆盖（`{"min":…,"max":…}`）。
fn parse_lane_domain(value: &Value) -> Result<AutomationValueDomain, Fault> {
    let object = value.as_object().ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`{LANE_DOMAIN_FIELD}` 必须是对象 {{\"min\":…,\"max\":…}} 或 null, \
                 实际收到 {value}"
            ), "field": format!("{SET_AUTOMATION_LANE_FIELD}.{LANE_DOMAIN_FIELD}"),
                "reason": "domainMustBeObjectOrNull",)
    })?;
    let min = read_number(object, "min")?;
    let max = read_number(object, "max")?;
    if min > max {
        return Err(fault_json!(
            invalid_param,
            format!("自动化取值域要求 min <= max，实际 min={min}, max={max}（不静默交换端点）"),
            "field": format!("{SET_AUTOMATION_LANE_FIELD}.{LANE_DOMAIN_FIELD}"),
            "reason": "domainMinGreaterThanMax",
            "min": min,
            "max": max,
        ));
    }
    AutomationValueDomain::new(min, max).map_err(|error| from_model("自动化取值域", &error))
}

/// 写模式的**规范名**（与 [`read_optional_write_mode`] 的词表同源）。
#[must_use]
pub fn write_mode_name(mode: AutomationWriteMode) -> String {
    lane_write_mode_name(mode).to_owned()
}

/// 读一个**有限**的 JSON 数字（`f64` → `f32`，与 `value` 的模型类型同宽）。
/// 读一组互为别名的数字字段（如 `value`/`volumeDb`/`gainDb`、`value`/`pan`，
/// T-FIX-2020872）：同现且值不一致时响亮拒绝（同 `conflictingScaleAliases`
/// 口径），不再静默按优先级取一；同值别名可接受；全缺时报首选字段缺失。
fn read_aliased_number(
    object: &Map<String, Value>,
    kind: &str,
    fields: &[&str],
) -> Result<f32, Fault> {
    let mut present: Vec<(&str, f32)> = Vec::new();
    for field in fields {
        if object.contains_key(*field) {
            present.push((field, read_number(object, field)?));
        }
    }
    let Some((first_field, first_value)) = present.first().copied() else {
        return read_number(object, fields[0]);
    };
    if let Some((field, _)) = present
        .iter()
        .find(|(_, value)| *value != first_value)
        .copied()
    {
        let given: Vec<String> = present
            .iter()
            .map(|(name, value)| format!("`{name}` = {value}"))
            .collect();
        return Err(fault_json!(invalid_param, format!(
                "`{kind}` 的别名字段自相矛盾（{}），拒绝静默按优先级取一；只保留一个字段，或让它们同值",
                given.join("，")
            ), "reason": "conflictingMixerAliases",
            "field": field,
            "conflictingFields": present.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            "values": present.iter().map(|(_, value)| *value).collect::<Vec<_>>(),
            "hint": format!("`{first_field}` 与 `{field}` 是同一参数的别名，同给须同值"),));
    }
    Ok(first_value)
}

fn read_number(object: &Map<String, Value>, field: &str) -> Result<f32, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "数字"))?;
    let number = raw.as_f64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是数字, 实际收到 {}", bounded_value_echo(raw)), "field": field, "reason": "valueMustBeNumber")
    })?;
    #[allow(clippy::cast_possible_truncation)]
    let value = number as f32;
    if !value.is_finite() {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 收窄到 f32 后不是有限数: 输入 {number}, f32 {value}"), "field": field,
                "value": number,
                "narrowedToF32": value.to_string(),
                "reason": "nonFiniteValue",),
        );
    }
    // ISS-MYCUI330-3FD223: a nonzero input that narrows to exactly
    // 0.0 (e.g. a setParam delta of 1e-50) must reject as loudly as
    // the overflow above, never silently become a no-op that is
    // indistinguishable from passing 0.
    if number != 0.0 && value == 0.0 {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 非零但收窄到 f32 后下溢为 0: 输入 {number}; 请传 0 表示不改动, 或传 f32 可表示的非零值 (最小正 subnormal 约 1.4e-45)"), "field": field,
                "value": number,
                "narrowedToF32": value.to_string(),
                "reason": "valueUnderflowsToZero",),
        );
    }
    Ok(value)
}

/// 先按 `f64` 校验有限性及 `[min, max]` 值域，再窄化到 `f32`（`RT01 #1/#2`、`ISS-MXWHPJMQ`）。
fn read_bounded_f32(
    object: &Map<String, Value>,
    field: &str,
    min: f64,
    max: f64,
    reason: &str,
) -> Result<f32, Fault> {
    let raw = object.get(field).ok_or_else(|| missing(field, "数字"))?;
    let number = raw.as_f64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是数字, 实际收到 {}", bounded_value_echo(raw)), "field": field, "reason": "valueMustBeNumber")
    })?;
    if !number.is_finite() {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 必须是有限数, 实际收到 {number}"), "field": field, "received": number, "reason": "nonFiniteValue"),
        );
    }
    if !(min..=max).contains(&number) {
        return Err(fault_json!(
            invalid_param,
            format!("`{field}` 超出合法范围 {min}..={max}, 实际收到 {number}"),
            "field": field,
            "received": number,
            "min": min,
            "max": max,
            "reason": reason,
        ));
    }
    #[allow(clippy::cast_possible_truncation)]
    Ok(number as f32)
}

/// 解析 `note` 对象。
fn parse_note(object: &Map<String, Value>) -> Result<MidiNote, Fault> {
    reject_unknown_note_fields(object)?;
    let id = match object.get("id") {
        None | Some(Value::Null) => deterministic_id(&format!(
            "note:{start}:{pitch}:{duration}",
            start = object.get("startTick").and_then(Value::as_u64).unwrap_or(0),
            pitch = object.get("pitch").and_then(Value::as_u64).unwrap_or(0),
            duration = object
                .get("durationTicks")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )),
        Some(value) => {
            let text = value
                .as_str()
                .ok_or_else(|| Fault::invalid_param_msg("`note.id` 必须是字符串"))?;
            EntityId::from_str(text).map_err(|error| {
                Fault::invalid_param_msg(format!("`note.id` 不是合法 ULID: {error}"))
            })?
        }
    };
    let start_tick = read_u64(object, "startTick")?;
    let keyswitch_art = if let Some(raw_art) = object.get("articulation") {
        let art_str = raw_art.as_str().ok_or_else(|| {
            fault_json!(
                invalid_param,
                format!("`note.articulation` 必须是字符串, 实际收到 {raw_art}"),
                "field": "articulation",
                "reason": "invalidArticulationType"
            )
        })?;
        let parsed = yeban_model::articulation::FolkArticulation::parse(art_str).ok_or_else(|| {
            fault_json!(
                invalid_param,
                format!("未知技法名 `{art_str}`; 合法键位技法: normal / grace_slide_up / grace_slide_down / wide_grace_slide / finger_tap / tail_turn"),
                "field": "articulation",
                "reason": "unknownKeyswitchArticulation",
                "received": art_str,
                "validKeyswitchArticulations": ["normal", "grace_slide_up", "grace_slide_down", "wide_grace_slide", "finger_tap", "tail_turn"]
            )
        })?;
        let Some(ks_pitch) = parsed.keyswitch_midi() else {
            return Err(fault_json!(
                invalid_param,
                format!("技法 `{}` ({}) 没有键位开关，请改用 CC20 自动化泳道（区 2: 64..=95，规范值 80）", parsed.id(), parsed.zh_label()),
                "field": "articulation",
                "reason": "articulationCc20Only",
                "articulation": parsed.id(),
                "cc20Zone": parsed.cc20_zone().map(|(lo, hi, canon)| serde_json::json!({"min": lo, "max": hi, "canonical": canon}))
            ));
        };
        Some((parsed, ks_pitch))
    } else {
        None
    };
    let pitch = if let Some((art, ks_pitch)) = keyswitch_art {
        if object.contains_key("pitch") {
            let explicit = read_range(object, "pitch", 0, MIDI_PITCH_MAX)?;
            if explicit != ks_pitch {
                return Err(fault_json!(
                    invalid_param,
                    format!("`note.pitch` = {explicit} 与技法 `{}` 的键位开关 MIDI {ks_pitch} 不一致", art.id()),
                    "field": "pitch",
                    "reason": "articulationPitchMismatch",
                    "articulation": art.id(),
                    "expectedPitch": ks_pitch,
                    "receivedPitch": explicit
                ));
            }
            explicit
        } else {
            ks_pitch
        }
    } else {
        read_range(object, "pitch", 0, MIDI_PITCH_MAX)?
    };
    let duration_ticks = if keyswitch_art.is_some() && !object.contains_key("durationTicks") {
        60
    } else {
        object
            .get("durationTicks")
            .ok_or_else(|| {
                fault_json!(invalid_param, "`add` 音符缺少 `durationTicks`：时值必须 ≥1 tick（960 tick = 一个四分音符）", "field": "durationTicks",
                        "reason": "missingNoteDuration",
                        "min": 1,
                        "expected": "integer >= 1",
                        "hint": "`durationTicks` 是必填正整数：从起点起算的 tick 长度，960 tick = 一个四分音符",)
            })?
            .as_u64()
            .ok_or_else(|| {
                Fault::invalid_param_msg(format!("`durationTicks` 必须是非负整数, 实际收到 {:?}", object.get("durationTicks")),
                )
            })?
    };
    let velocity = match object.get("velocity") {
        None => yeban_model::music::DEFAULT_VELOCITY,
        Some(_) => read_range(object, "velocity", 0, MIDI_VELOCITY_MAX)?,
    };
    let mut note = MidiNote::new(id, start_tick, pitch, duration_ticks);
    note.velocity = velocity;
    note.channel = read_channel(object)?;
    note.probability = read_probability(object)?;
    note.ratchet = read_ratchet(object)?;
    note.micro_timing_ticks = read_micro_timing(object)?;
    note.syllable = read_syllable(object)?;
    note.phonemes = read_phonemes(object)?;
    note.detune_cents = read_detune_cents(object)?;
    note.validate()
        .map_err(|error| from_model("音符校验", &error))?;
    note.slide = read_slide(object)?;
    note.pitch_bend_curve = read_pitch_bend_curve(object)?;
    note.validate()
        .map_err(|error| from_model("音符校验", &error))?;
    Ok(note)
}

/// 拒绝 `note` 对象里 [`NOTE_FIELDS`] 之外的键。
fn reject_unknown_note_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let unknown = some_or_return!(
        object
            .keys()
            .find(|key| !NOTE_FIELDS.contains(&key.as_str())),
        Ok(())
    );
    Err(
        fault_json!(invalid_param, format!("`note` 不接受字段 `{}`（不是可选项缺失, 而是拼写/不支持）", bounded_echo(unknown)), "field": bounded_echo(unknown),
            "supportedNoteFields": NOTE_FIELDS,
            "unsupportedNoteFields": [],
            "hint": "未知键不静默忽略: 去掉它, 或改用 supportedNoteFields 里的字段",),
    )
}

/// 读可选的 `note.channel`（缺省 = `None` = 遵循所属轨道默认通道）。
fn read_channel(object: &Map<String, Value>) -> Result<Option<u8>, Fault> {
    let value = some_or_return!(object.get(CHANNEL_FIELD), Ok(None));
    let number = value.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{CHANNEL_FIELD}` 必须是整数, 实际收到 {value}"))
    })?;
    if !(0..=i64::from(MIDI_CHANNEL_MAX)).contains(&number) {
        return Err(
            fault_json!(out_of_range, format!("`{CHANNEL_FIELD}` 越界: {number} 不在 0..={MIDI_CHANNEL_MAX}"), "field": CHANNEL_FIELD,
                "value": number,
                "min": 0,
                "max": MIDI_CHANNEL_MAX,),
        );
    }
    Ok(Some(number as u8))
}

/// 单音符 `syllable` 字节上限（Batch 20 #30：拦截 100k 歌词炸弹）。
const MAX_SYLLABLE_BYTES: usize = yeban_model::project::MAX_NOTE_SYLLABLE_BYTES;

/// 单音符 `phonemes` 项数上限。
const MAX_PHONEMES_LEN: usize = yeban_model::project::MAX_NOTE_PHONEMES;

/// 单个音素字符串字节上限。
const MAX_PHONEME_BYTES: usize = yeban_model::project::MAX_NOTE_PHONEME_BYTES;

/// 读可选的 `note.syllable`（歌词音节，缺省 = `None`）。
fn read_syllable(object: &Map<String, Value>) -> Result<Option<String>, Fault> {
    let value = some_or_return!(object.get(SYLLABLE_FIELD), Ok(None));
    let text = value.as_str().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{SYLLABLE_FIELD}` 必须是字符串, 实际收到 {value}"))
    })?;
    if text.len() > MAX_SYLLABLE_BYTES {
        return Err(fault_json!(
            out_of_range,
            format!(
                "`{SYLLABLE_FIELD}` length {} exceeds maximum {MAX_SYLLABLE_BYTES} bytes",
                text.len()
            ),
            "field": SYLLABLE_FIELD,
            "max": MAX_SYLLABLE_BYTES,
            "actual": text.len(),
        ));
    }
    Ok(Some(text.to_owned()))
}

/// 读可选的 `note.phonemes`（音素序列，缺省 = 空数组 = 无音素）。
fn read_phonemes(object: &Map<String, Value>) -> Result<Vec<String>, Fault> {
    let value = some_or_return!(object.get(PHONEMES_FIELD), Ok(Vec::new()));
    let items = value.as_array().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{PHONEMES_FIELD}` 必须是字符串数组, 实际收到 {value}"
        ))
    })?;
    if items.len() > MAX_PHONEMES_LEN {
        return Err(fault_json!(
            out_of_range,
            format!(
                "`{PHONEMES_FIELD}` length {} exceeds maximum {MAX_PHONEMES_LEN} entries",
                items.len()
            ),
            "field": PHONEMES_FIELD,
            "max": MAX_PHONEMES_LEN,
            "actual": items.len(),
        ));
    }
    items
        .iter()
        .map(|item| {
            let text = item.as_str().ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`{PHONEMES_FIELD}` 中的每个音素必须是字符串, 实际收到 {item}"
                ))
            })?;
            if text.trim().is_empty() {
                // ISS-MXSY3IZE-7E79B7: reject empty or whitespace-only phoneme strings loudly.
                return Err(fault_json!(
                    invalid_param,
                    format!("`{PHONEMES_FIELD}` 中的音素不得为空或纯空白"),
                    "field": PHONEMES_FIELD,
                    "reason": "emptyPhonemeEntry",
                ));
            }
            if text.len() > MAX_PHONEME_BYTES {
                return Err(fault_json!(
                    out_of_range,
                    format!(
                        "`{PHONEMES_FIELD}` entry length {} exceeds maximum {MAX_PHONEME_BYTES} bytes",
                        text.len()
                    ),
                    "field": PHONEMES_FIELD,
                    "max": MAX_PHONEME_BYTES,
                    "actual": text.len(),
                ));
            }
            Ok(text.to_owned())
        })
        .collect()
}

/// 读一个**必填但可为 `null`** 的表现力字段（`setNoteExpression` 专用）。
fn read_required_nullable<T>(
    object: &Map<String, Value>,
    field: &str,
    read: impl FnOnce(&Map<String, Value>) -> Result<Option<T>, Fault>,
) -> Result<Option<T>, Fault> {
    match object.get(field) {
        None => Err(missing(field, "该字段的值或 null（缺键 ⛔ 不等于 null）")),
        Some(Value::Null) => Ok(None),
        Some(_) => read(object),
    }
}

/// 读可选的 `note.ratchet`（缺省 = `None` = 等价于 1）。
fn read_ratchet(object: &Map<String, Value>) -> Result<Option<u8>, Fault> {
    let value = some_or_return!(object.get(RATCHET_FIELD), Ok(None));
    let number = value.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{RATCHET_FIELD}` 必须是整数, 实际收到 {value}"))
    })?;
    if !(i64::from(RATCHET_MIN)..=i64::from(RATCHET_MAX)).contains(&number) {
        return Err(
            fault_json!(out_of_range, format!("`{RATCHET_FIELD}` 越界: {number} 不在 {RATCHET_MIN}..={RATCHET_MAX}"), "field": RATCHET_FIELD,
                "value": number,
                "min": RATCHET_MIN,
                "max": RATCHET_MAX,),
        );
    }
    Ok(Some(u8::try_from(number).unwrap_or(RATCHET_MAX)))
}

/// 读可选的 `note.detuneCents`（缺省 = `None` = 等价于 `0.0` 音分）。
fn read_detune_cents(object: &Map<String, Value>) -> Result<Option<f32>, Fault> {
    let value = some_or_return!(object.get(DETUNE_CENTS_FIELD), Ok(None));
    if value.is_null() {
        return Ok(None);
    }
    parse_detune_cents_value(value, DETUNE_CENTS_FIELD).map(Some)
}

/// 读必填可空字段 `detuneCents`（`setNoteDetune` 用，`null` = 清空）。
fn read_required_detune_cents(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<f32>, Fault> {
    let value = object.get(field).ok_or_else(|| {
        Fault::invalid_param_msg(format!("缺少必填字段 `{field}`（有限音分或 null）"))
    })?;
    if value.is_null() {
        return Ok(None);
    }
    parse_detune_cents_value(value, field).map(Some)
}

fn parse_detune_cents_value(value: &Value, field: &str) -> Result<f32, Fault> {
    let number = value.as_f64().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{field}` 必须是数字, 实际收到 {value}"))
    })?;
    let max = f64::from(NOTE_DETUNE_CENTS_MAX_ABS);
    if !number.is_finite() || !(-max..=max).contains(&number) {
        return Err(fault_json!(
            out_of_range,
            format!("`{field}` 越界: {number} 不在 -{max}..={max}"),
            "field": field,
            "value": number,
            "min": -max,
            "max": max,
        ));
    }
    Ok(number as f32)
}

/// 读可选的 `note.microTimingTicks`（缺省 = `None` = 等价于 0）。
fn read_micro_timing(object: &Map<String, Value>) -> Result<Option<i16>, Fault> {
    let value = some_or_return!(object.get(MICRO_TIMING_FIELD), Ok(None));
    let number = value.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{MICRO_TIMING_FIELD}` 必须是整数, 实际收到 {value}"
        ))
    })?;
    let bound = i64::from(MICRO_TIMING_MAX_ABS);
    if !(-bound..=bound).contains(&number) {
        return Err(fault_json!(out_of_range, format!(
                "`{MICRO_TIMING_FIELD}` 越界: {number} 不在 {}..={}",
                -bound, bound
            ), "field": MICRO_TIMING_FIELD,
                "value": number,
                "min": -bound,
                "max": bound,));
    }
    Ok(Some(i16::try_from(number).unwrap_or(MICRO_TIMING_MAX_ABS)))
}

/// 曲线形状错误的统一出口：`INVALID_PARAMETER_RANGE` + `field` / `index`。
fn pitch_bend_shape_error(field: &str, index: usize, detail: String) -> Fault {
    fault_json!(invalid_param, detail, "field": field, "index": index,)
}

/// 读 `add.note.pitchBendCurve`（缺省 = `Vec::new()` = 无弯音）。
fn read_pitch_bend_curve(object: &Map<String, Value>) -> Result<Vec<(u64, i16)>, Fault> {
    let value = some_or_return!(object.get(PITCH_BEND_CURVE_FIELD), Ok(Vec::new()));
    read_pitch_bend_curve_value(value, PITCH_BEND_CURVE_FIELD)
}

/// 读一个**必填**的弯音曲线字段（`field` 必须是 [`SET_NOTE_PITCH_SHAPE_FIELDS`] 的一员）。
fn read_required_pitch_bend_curve(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Vec<(u64, i16)>, Fault> {
    let value = object.get(field).ok_or_else(|| {
        missing(
            field,
            "[[tick, cents], ...]（空数组 = 无弯音；⛔ 不收 null）",
        )
    })?;
    read_pitch_bend_curve_value(value, field)
}

/// 弯音曲线解析的**唯一**核心：结构 → tick 升序 → `cents` 闭区间。
fn read_pitch_bend_curve_value(value: &Value, field: &str) -> Result<Vec<(u64, i16)>, Fault> {
    let pairs = some_or_return!(
        value.as_array(),
        Err(
            fault_json!(invalid_param, format!("`{field}` 必须是 [tick, cents] 数组, 实际收到 {value}"), "field": field,)
        )
    );
    let mut raw: Vec<(u64, i64)> = Vec::with_capacity(pairs.len());
    for (index, pair) in pairs.iter().enumerate() {
        let items = some_or_return!(
            pair.as_array(),
            Err(pitch_bend_shape_error(
                field,
                index,
                format!("`{field}[{index}]` 必须是 [tick, cents] 二元组, 实际收到 {pair}"),
            ))
        );
        if items.len() != 2 {
            return Err(pitch_bend_shape_error(
                field,
                index,
                format!(
                    "`{field}[{index}]` 必须恰好 2 个元素 [tick, cents], 实际 {} 个",
                    items.len()
                ),
            ));
        }
        let tick = some_or_return!(
            items[0].as_u64(),
            Err(pitch_bend_shape_error(
                field,
                index,
                format!(
                    "`{field}[{index}][0]` 的 tick 必须是非负整数, 实际收到 {}",
                    items[0]
                ),
            ))
        );
        let cents = some_or_return!(
            items[1].as_i64(),
            Err(pitch_bend_shape_error(
                field,
                index,
                format!(
                    "`{field}[{index}][1]` 的 cents 必须是整数, 实际收到 {}",
                    items[1]
                ),
            ))
        );
        raw.push((tick, cents));
    }
    for index in 1..raw.len() {
        let (previous, _) = raw[index - 1];
        let (tick, _) = raw[index];
        if tick <= previous {
            return Err(fault_json!(invalid_param, format!(
                    "`{field}[{index}]` 的 tick 必须严格大于前一个 tick: {tick} 不大于 {previous}"
                ), "field": field,
                    "index": index,
                    "previousTick": previous,
                    "tick": tick,));
        }
    }
    let bound = i64::from(PITCH_BEND_CENTS_MAX_ABS);
    let mut curve = Vec::with_capacity(raw.len());
    for (index, (tick, cents)) in raw.into_iter().enumerate() {
        if !(-bound..=bound).contains(&cents) {
            return Err(fault_json!(out_of_range, format!(
                    "`{field}[{index}][1]` 的 cents 越界: {cents} 不在 {}..={}",
                    -bound, bound
                ), "field": field,
                    "index": index,
                    "tick": tick,
                    "value": cents,
                    "min": -bound,
                    "max": bound,));
        }
        curve.push((
            tick,
            i16::try_from(cents).unwrap_or(PITCH_BEND_CENTS_MAX_ABS),
        ));
    }
    Ok(curve)
}

/// 读一个**必填但可为 `null`** 的弯音音分（`null` = 删除该 tick 的点）。
fn read_required_pitch_bend_cents(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<i16>, Fault> {
    let raw = object.get(field).ok_or_else(|| {
        missing(
            field,
            "整数音分或 null（null = 删除该 tick 的点；缺键 ⛔ 不等于 null）",
        )
    })?;
    if raw.is_null() {
        return Ok(None);
    }
    let cents = raw.as_i64().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是整数音分, 实际收到 {raw}"), "field": field,
                "reason": "centsMustBeInteger",
                "received": raw,)
    })?;
    let bound = i64::from(PITCH_BEND_CENTS_MAX_ABS);
    if !(-bound..=bound).contains(&cents) {
        return Err(fault_json!(out_of_range, format!(
                "`{field}` 的 cents 越界: {cents} 不在 {}..={}",
                -bound, bound
            ), "field": field,
                "value": cents,
                "min": -bound,
                "max": bound,));
    }
    Ok(Some(
        i16::try_from(cents).unwrap_or(PITCH_BEND_CENTS_MAX_ABS),
    ))
}

/// 读可选的 `note.slide`（缺省 = `None` = 无滑音）。
fn read_slide(object: &Map<String, Value>) -> Result<Option<SlideConfig>, Fault> {
    let value = some_or_return!(object.get(SLIDE_FIELD), Ok(None));
    read_slide_value(value, SLIDE_FIELD).map(Some)
}

/// 读一个**必填但可为 `null`** 的滑音字段（`null` = 清空 = 模型的 `None`）。
fn read_required_nullable_slide(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<SlideConfig>, Fault> {
    match object.get(field) {
        None => Err(missing(
            field,
            "滑音对象或 null（null = 清空 = 无滑音；缺键 ⛔ 不等于 null）",
        )),
        Some(Value::Null) => Ok(None),
        Some(value) => read_slide_value(value, field).map(Some),
    }
}

/// 滑音对象解析的**唯一**核心。
fn read_slide_value(value: &Value, field: &str) -> Result<SlideConfig, Fault> {
    let slide = some_or_return!(
        value.as_object(),
        Err(fault_json!(invalid_param, format!(
                "`{field}` 必须是对象 {{durationTicks, targetPitch, curve?}}, 实际收到 {value}"
            ), "field": field,
                "supportedSlideFields": SLIDE_FIELDS,))
    );
    if let Some(unknown) = slide
        .keys()
        .find(|key| !SLIDE_FIELDS.contains(&key.as_str()))
    {
        return Err(
            fault_json!(invalid_param, format!("`{field}` 不接受字段 `{unknown}`（不是可选项缺失, 而是拼写/不支持）"), "field": format!("{field}.{unknown}"),
                "supportedSlideFields": SLIDE_FIELDS,
                "hint": "未知键不静默忽略: 去掉它, 或改用 supportedSlideFields 里的字段",),
        );
    }
    let target_raw = slide.get(SLIDE_TARGET_PITCH_FIELD).ok_or_else(|| {
        missing(
            &format!("{field}.{SLIDE_TARGET_PITCH_FIELD}"),
            "整数 MIDI 音高 0..=127（滑音没有目标就不是滑音）",
        )
    })?;
    let duration_raw = slide
        .get(SLIDE_DURATION_FIELD)
        .ok_or_else(|| missing(&format!("{field}.{SLIDE_DURATION_FIELD}"), "非零整数 tick"))?;
    let target = target_raw.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{field}.{SLIDE_TARGET_PITCH_FIELD}` 必须是整数, 实际收到 {target_raw}"
        ))
    })?;
    let duration = duration_raw.as_u64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{field}.{SLIDE_DURATION_FIELD}` 必须是非负整数 tick, 实际收到 {duration_raw}"
        ))
    })?;
    if !(0..=i64::from(MIDI_PITCH_MAX)).contains(&target) {
        return Err(fault_json!(out_of_range, format!(
                "`{field}.{SLIDE_TARGET_PITCH_FIELD}` 越界: {target} 不在 0..={MIDI_PITCH_MAX}"
            ), "field": format!("{field}.{SLIDE_TARGET_PITCH_FIELD}"),
                "value": target,
                "min": 0,
                "max": MIDI_PITCH_MAX,));
    }
    if duration == 0 {
        return Err(
            fault_json!(out_of_range, format!("`{field}.{SLIDE_DURATION_FIELD}` 越界: 0 不在 1..=u64::MAX"), "field": format!("{field}.{SLIDE_DURATION_FIELD}"),
                "value": 0,
                "min": 1,),
        );
    }
    let curve = super::automation::parse_curve(slide.get(SLIDE_CURVE_FIELD), field)?;
    Ok(SlideConfig {
        duration_ticks: duration,
        target_pitch: u8::try_from(target).unwrap_or(MIDI_PITCH_MAX),
        curve,
    })
}

/// 读可选的 `note.probability`（缺省 = `None` = 必然触发）。
fn read_probability(object: &Map<String, Value>) -> Result<Option<f32>, Fault> {
    let value = some_or_return!(object.get(PROBABILITY_FIELD), Ok(None));
    let raw = value.as_f64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{PROBABILITY_FIELD}` 必须是数字, 实际收到 {value}"
        ))
    })?;
    if raw.is_nan() || raw < f64::from(PROBABILITY_MIN) || raw > f64::from(PROBABILITY_MAX) {
        return Err(Fault::out_of_range(
            format!(
                "`{PROBABILITY_FIELD}` 越界: {raw} 不在 {PROBABILITY_MIN:?}..={PROBABILITY_MAX:?}"
            ),
            serde_json::json!({
                "field": PROBABILITY_FIELD,
                "value": raw,
                "min": PROBABILITY_MIN,
                "max": PROBABILITY_MAX,
            }),
        ));
    }
    #[allow(clippy::cast_possible_truncation)]
    Ok(Some(raw as f32))
}

/// 把"整片段"形态的 `NoteOp` 在**当前投影**上展开成音符级条目。
fn expand_clip_level_op(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    op: &NoteOp,
) -> Result<Option<Vec<NoteOp>>, Fault> {
    let seed_track_name = project
        .tracks
        .get(track_id)
        .map(|track| track.name.clone())
        .unwrap_or_default();
    if let NoteOp::AddChord { notes } | NoteOp::AddNotes { notes } = op {
        return Ok(Some(
            notes
                .iter()
                .map(|note| NoteOp::Add {
                    note: Box::new(note.clone()),
                })
                .collect(),
        ));
    }
    if let NoteOp::SplitNote {
        note_id,
        split_tick,
    } = op
    {
        let model_ops = yeban_model::note_ops::split_note_ops(
            project,
            *track_id,
            *clip_id,
            *note_id,
            *split_tick,
        );
        if model_ops.is_empty() {
            return Err(Fault::invalid_param_msg(
                "splitNote requires an existing note and splitTick strictly inside its span",
            ));
        }
        return Ok(Some(
            model_ops
                .into_iter()
                .filter_map(|mop| match mop {
                    Op::DeleteNote { note_id, .. } => Some(NoteOp::Delete {
                        note_id,
                        clip_id: None,
                    }),
                    Op::AddNote { note, .. } => Some(NoteOp::Add {
                        note: Box::new(note),
                    }),
                    _ => None,
                })
                .collect(),
        ));
    }
    if let NoteOp::MergeNotes { note_ids } = op {
        let model_ops =
            yeban_model::note_ops::merge_notes_ops(project, *track_id, *clip_id, note_ids)
                .map_err(Fault::invalid_param_msg)?;
        return Ok(Some(
            model_ops
                .into_iter()
                .filter_map(|mop| match mop {
                    Op::DeleteNote { note_id, .. } => Some(NoteOp::Delete {
                        note_id,
                        clip_id: None,
                    }),
                    Op::AddNote { note, .. } => Some(NoteOp::Add {
                        note: Box::new(note),
                    }),
                    _ => None,
                })
                .collect(),
        ));
    }
    let needs_notes = matches!(
        op,
        NoteOp::TransposeClip { .. }
            | NoteOp::ShiftClip { .. }
            | NoteOp::ScaleSnapClip { .. }
            | NoteOp::ModeTransformClip { .. }
            | NoteOp::QuantizeClip { .. }
            | NoteOp::InvertClip { .. }
            | NoteOp::RetrogradeClip { .. }
            | NoteOp::SplitNote { .. }
            | NoteOp::MergeNotes { .. }
            | NoteOp::HumanizeClip { .. }
            | NoteOp::VelocityShapeClip { .. }
            | NoteOp::ChordStaggerClip { .. }
    );
    if !needs_notes {
        return Ok(None);
    }
    let clip = project
        .clip_pool
        .get(clip_id)
        .ok_or_else(|| Fault::clip_not_found_msg(format!("clip not found: {clip_id}")))?;
    let notes = clip.content.notes().ok_or_else(|| {
        Fault::clip_not_midi(
            clip_id.to_canonical_string(),
            format!("片段 {clip_id} 不是 MIDI 片段, 没有音符集合"),
            if matches!(op, NoteOp::QuantizeClip { .. }) {
                AUDIO_CLIP_ALIGN_HINT
            } else {
                NOTE_OP_NEEDS_MIDI_HINT
            },
        )
    })?;
    if !matches!(
        op,
        NoteOp::ScaleSnapClip { .. } | NoteOp::ModeTransformClip { .. }
    ) && let Some(selection) = op.selection_filter()
    {
        let available: BTreeSet<EntityId> = notes.keys().copied().collect();
        validate_selection_note_ids(&available, selection, &[*clip_id])?;
    }
    if let Some(plan) = plan_pitch_transform(project, clip_id, op)? {
        return Ok(Some(plan.ops));
    }
    let expanded: Vec<NoteOp> = match op {
        NoteOp::TransposeClip {
            delta_pitch,
            selection,
        } => {
            let scoped = filtered_clip_notes(notes, selection);
            scoped
                .keys()
                .map(|note_id| NoteOp::Move {
                    note_id: *note_id,
                    delta_tick: 0,
                    delta_pitch: *delta_pitch,
                    clip_id: None,
                })
                .collect()
        }
        NoteOp::ShiftClip {
            delta_tick,
            delta_pitch,
            selection,
        } => {
            // 有选区才走到展开（无选区在 compile 期编译成紧凑
            // `Op::ShiftClipNotes`，见 compile_inner_tracked）。
            let scoped = filtered_clip_notes(notes, selection);
            scoped
                .keys()
                .map(|note_id| NoteOp::Move {
                    note_id: *note_id,
                    delta_tick: *delta_tick,
                    delta_pitch: *delta_pitch,
                    clip_id: None,
                })
                .collect()
        }
        NoteOp::QuantizeClip {
            grid_ticks,
            strength_permille,
            swing_permille,
            selection,
        } => {
            // 修复 ISS-MXW1IXI9-1917B2：同音高量化落到同一 tick 时确定性去重，
            // 保留更早（其次更高力度、更小 note_id）的音符，删除重叠副本。
            let scoped = filtered_clip_notes(notes, selection);
            let mut targets: Vec<(EntityId, &MidiNote, u64)> = scoped
                .iter()
                .map(|(note_id, note)| {
                    let snapped = quantize_tick_with_swing(
                        note.start_tick,
                        *grid_ticks,
                        *strength_permille,
                        *swing_permille,
                    );
                    (*note_id, note, snapped)
                })
                .collect();
            targets.sort_by_key(|(note_id, note, snapped)| {
                (
                    note.pitch,
                    *snapped,
                    note.start_tick,
                    std::cmp::Reverse(note.velocity),
                    *note_id,
                )
            });
            let mut seen: BTreeSet<(u8, u64)> = BTreeSet::new();
            let mut expanded = Vec::new();
            for (note_id, note, snapped) in targets {
                if !seen.insert((note.pitch, snapped)) {
                    expanded.push(NoteOp::Delete {
                        note_id,
                        clip_id: None,
                    });
                    continue;
                }
                if snapped != note.start_tick {
                    expanded.push(NoteOp::SetTiming {
                        note_id,
                        start_tick: snapped,
                        duration_ticks: note.duration_ticks,
                    });
                }
                let scaled = quantize_micro_timing(note.micro_timing_ticks, *strength_permille);
                if scaled != note.micro_timing_ticks {
                    expanded.push(NoteOp::SetNoteExpression {
                        note_id,
                        new_probability: note.probability,
                        new_ratchet: note.ratchet,
                        new_micro_timing_ticks: scaled,
                    });
                }
            }
            expanded
        }
        NoteOp::InvertClip {
            axis_pitch,
            selection,
        } => {
            let scoped = filtered_clip_notes(notes, selection);
            // 修复 ISS-MXWKY59Q-588E12：奇跨度默认轴直接保留 2*axis = lo + hi，
            // 确保倒影为严格对合变换（invert(invert(x)) == x）。
            let (axis_display, two_axis): (u8, i16) = match axis_pitch {
                Some(axis) => (*axis, 2 * i16::from(*axis)),
                None => {
                    let (mut lo, mut hi) = (u8::MAX, 0u8);
                    for note in scoped.values() {
                        lo = lo.min(note.pitch);
                        hi = hi.max(note.pitch);
                    }
                    (lo.saturating_add(hi) / 2, i16::from(lo) + i16::from(hi))
                }
            };
            let mut pairs = Vec::with_capacity(scoped.len() * 2);
            for (note_id, note) in &scoped {
                let mirrored = two_axis - i16::from(note.pitch);
                if !(0..=i16::from(MIDI_PITCH_MAX)).contains(&mirrored) {
                    return Err(fault_json!(out_of_range, format!(
                            "倒影后音高越界: axis={axis_display} 把 {} 映到 {mirrored} (不在 0..={MIDI_PITCH_MAX})",
                            note.pitch
                        ), "noteId": note_id.to_canonical_string(),
                            "pitch": note.pitch,
                            "axisPitch": axis_display,
                            "mirroredPitch": mirrored,));
                }
                pairs.push(NoteOp::Delete {
                    note_id: *note_id,
                    clip_id: None,
                });
                let mut note = note.clone();
                note.pitch = mirrored as u8;
                for (_, cents) in &mut note.pitch_bend_curve {
                    *cents = cents.saturating_neg();
                }
                if let Some(ref mut slide) = note.slide {
                    let mirrored_target = two_axis - i16::from(slide.target_pitch);
                    if !(0..=i16::from(MIDI_PITCH_MAX)).contains(&mirrored_target) {
                        return Err(fault_json!(
                            out_of_range,
                            format!(
                                "倒影后滑音目标音高越界: axis={axis_display} 把 {} 映到 {mirrored_target} (不在 0..={MIDI_PITCH_MAX})",
                                slide.target_pitch
                            ),
                            "reason": "invertSlideTargetOutOfRange",
                            "noteId": note_id.to_canonical_string(),
                            "targetPitch": slide.target_pitch,
                            "axisPitch": axis_display,
                            "mirroredTargetPitch": mirrored_target,
                        ));
                    }
                    slide.target_pitch = mirrored_target as u8;
                }
                pairs.push(NoteOp::Add {
                    note: Box::new(note),
                });
            }
            pairs
        }
        NoteOp::RetrogradeClip { selection, .. } => {
            let scoped = filtered_clip_notes(notes, selection);
            let span_start = scoped.values().map(|note| note.start_tick).min();
            let span_end = scoped
                .values()
                .map(|note| note.start_tick + note.duration_ticks)
                .max();
            match (span_start, span_end) {
                (Some(lo), Some(hi)) => {
                    let mut out = Vec::with_capacity(scoped.len() * 2);
                    for (note_id, note) in &scoped {
                        let new_start = lo + hi - note.start_tick - note.duration_ticks;
                        let new_micro = note.micro_timing_ticks.map(i16::saturating_neg);
                        if note.pitch_bend_curve.is_empty() && note.slide.is_none() {
                            out.push(NoteOp::SetTiming {
                                note_id: *note_id,
                                start_tick: new_start,
                                duration_ticks: note.duration_ticks,
                            });
                            if new_micro != note.micro_timing_ticks {
                                out.push(NoteOp::SetNoteExpression {
                                    note_id: *note_id,
                                    new_probability: note.probability,
                                    new_ratchet: note.ratchet,
                                    new_micro_timing_ticks: new_micro,
                                });
                            }
                        } else {
                            let mut reversed_curve: Vec<(u64, i16)> = note
                                .pitch_bend_curve
                                .iter()
                                .map(|&(t, cents)| (note.duration_ticks.saturating_sub(t), cents))
                                .collect();
                            reversed_curve.sort_by_key(|&(t, _)| t);
                            let mut updated = note.clone();
                            updated.start_tick = new_start;
                            updated.micro_timing_ticks = new_micro;
                            updated.pitch_bend_curve = reversed_curve;
                            // ISS-MY24RFKY-8746E0: retrograde mirrors slide direction (pitch <-> target_pitch).
                            if let Some(ref mut slide) = updated.slide {
                                std::mem::swap(&mut updated.pitch, &mut slide.target_pitch);
                            }
                            out.push(NoteOp::Delete {
                                note_id: *note_id,
                                clip_id: None,
                            });
                            out.push(NoteOp::Add {
                                note: Box::new(updated),
                            });
                        }
                    }
                    out
                }
                _ => Vec::new(),
            }
        }
        NoteOp::HumanizeClip {
            seed,
            time_jitter_ticks,
            velocity_jitter,
            model,
            timing_std_ticks,
            velocity_std,
            ar_alpha_permille,
            hmm_stay_permille,
            hurst_permille,
            fgn_weight_permille,
            selection,
        } => {
            let scoped = filtered_clip_notes(notes, selection);
            let effective_seed = humanize::derive_track_seed(*seed, &seed_track_name);
            let mut pairs = Vec::with_capacity(scoped.len() * 2);
            // T-FIX-2020803 (ISS-MYAOAWPH-38D298): only emit an op when the
            // value actually changes. Unchanged-value ops made time-only
            // humanize proposals unmergeable after any orthogonal velocity
            // edit (false conflict) and turned zero-jitter humanize into
            // history pollution instead of a disclosed no-op. A missing
            // micro (None) already means 0, so writing Some(0) is a change
            // in representation only and must not be emitted either.
            let push_pair = |pairs: &mut Vec<NoteOp>,
                             note_id: &EntityId,
                             note: &MidiNote,
                             micro: i16,
                             velocity: u8| {
                if micro != note.micro_timing_ticks.unwrap_or(0) {
                    pairs.push(NoteOp::SetNoteExpression {
                        note_id: *note_id,
                        new_probability: note.probability,
                        new_ratchet: note.ratchet,
                        new_micro_timing_ticks: Some(micro),
                    });
                }
                if velocity != note.velocity {
                    pairs.push(NoteOp::Velocity {
                        note_id: *note_id,
                        velocity,
                        clip_id: None,
                    });
                }
            };
            match model {
                HumanizeModel::Uniform => {
                    for (index, (note_id, note)) in scoped.iter().enumerate() {
                        let jitter = |channel: u64| -> i64 {
                            let mut x = effective_seed
                                .wrapping_add(0x9E37_79B9_7F4A_7C15)
                                .wrapping_add((index as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
                                .wrapping_add(channel.wrapping_mul(0x94D0_49BB_1331_11EB));
                            x ^= x >> 30;
                            x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                            x ^= x >> 27;
                            x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
                            x ^= x >> 31;
                            (x >> 33) as i64
                        };
                        let micro = if *time_jitter_ticks == 0 {
                            note.micro_timing_ticks.unwrap_or(0)
                        } else {
                            let span = (*time_jitter_ticks)
                                .min(u64::try_from(MICRO_TIMING_MAX_ABS).unwrap_or(240));
                            let jitter = (jitter(0) % (2 * span as i64 + 1)) - span as i64;
                            let base = i64::from(note.micro_timing_ticks.unwrap_or(0));
                            (base + jitter).clamp(
                                -i64::from(MICRO_TIMING_MAX_ABS),
                                i64::from(MICRO_TIMING_MAX_ABS),
                            ) as i16
                        };
                        let velocity = if *velocity_jitter == 0 {
                            note.velocity
                        } else {
                            let span = i64::from(*velocity_jitter);
                            let jitter = (jitter(1) % (2 * span + 1)) - span;
                            (i64::from(note.velocity) + jitter)
                                .clamp(1, i64::from(MIDI_VELOCITY_MAX))
                                as u8
                        };
                        push_pair(&mut pairs, note_id, note, micro, velocity);
                    }
                }
                HumanizeModel::Structured => {
                    let mut ordered: Vec<(&EntityId, &MidiNote)> = scoped.iter().collect();
                    ordered.sort_by(|left, right| {
                        left.1
                            .start_tick
                            .cmp(&right.1.start_tick)
                            .then(left.1.pitch.cmp(&right.1.pitch))
                            .then(left.0.cmp(right.0))
                    });
                    let params = StructuredParams::resolve(
                        *time_jitter_ticks,
                        *velocity_jitter,
                        *timing_std_ticks,
                        *velocity_std,
                        *ar_alpha_permille,
                        humanize::LayerParams::resolve(
                            *hmm_stay_permille,
                            *hurst_permille,
                            *fgn_weight_permille,
                        ),
                    );
                    let deviations = humanize::structured_deviations(
                        effective_seed,
                        ordered.len(),
                        *time_jitter_ticks,
                        *velocity_jitter,
                        &params,
                    );
                    for (index, (note_id, note)) in ordered.iter().enumerate() {
                        let micro = if *time_jitter_ticks == 0 {
                            note.micro_timing_ticks.unwrap_or(0)
                        } else {
                            let base = i64::from(note.micro_timing_ticks.unwrap_or(0));
                            (base + deviations.timing[index]).clamp(
                                -i64::from(MICRO_TIMING_MAX_ABS),
                                i64::from(MICRO_TIMING_MAX_ABS),
                            ) as i16
                        };
                        let velocity = if *velocity_jitter == 0 {
                            note.velocity
                        } else {
                            (i64::from(note.velocity) + deviations.velocity[index])
                                .clamp(1, i64::from(MIDI_VELOCITY_MAX))
                                as u8
                        };
                        push_pair(&mut pairs, note_id, note, micro, velocity);
                    }
                }
            }
            pairs
        }
        NoteOp::VelocityShapeClip {
            seed,
            comfort_min,
            comfort_max,
            accent_min,
            ghost_min,
            ghost_max,
            strength_permille,
            jitter,
            selection,
        } => {
            let scoped = filtered_clip_notes(notes, selection);
            let effective_seed = humanize::derive_track_seed(*seed, &seed_track_name);
            let mut ordered: Vec<(&EntityId, &MidiNote)> = scoped.iter().collect();
            ordered.sort_by(|left, right| {
                left.1
                    .start_tick
                    .cmp(&right.1.start_tick)
                    .then(left.1.pitch.cmp(&right.1.pitch))
                    .then(left.0.cmp(right.0))
            });
            let params = VelocityShapeParams {
                comfort_min: *comfort_min,
                comfort_max: *comfort_max,
                accent_min: *accent_min,
                ghost_min: *ghost_min,
                ghost_max: *ghost_max,
                strength_permille: *strength_permille,
                jitter: *jitter,
            };
            let refs: Vec<&MidiNote> = ordered.iter().map(|(_, note)| *note).collect();
            let shaped = shape_velocities(&refs, effective_seed, &params);
            ordered
                .iter()
                .zip(shaped.iter())
                .filter(|((_, note), new_velocity)| **new_velocity != note.velocity)
                .map(|((note_id, _), new_velocity)| NoteOp::Velocity {
                    note_id: **note_id,
                    velocity: *new_velocity,
                    clip_id: None,
                })
                .collect()
        }
        NoteOp::ChordStaggerClip {
            seed,
            stagger_ticks,
            direction,
            jitter_ticks,
        } => {
            let effective_seed = humanize::derive_track_seed(*seed, &seed_track_name);
            let mut ordered: Vec<(&EntityId, &MidiNote)> = notes.iter().collect();
            ordered.sort_by(|left, right| {
                left.1
                    .start_tick
                    .cmp(&right.1.start_tick)
                    .then(left.1.pitch.cmp(&right.1.pitch))
                    .then(left.0.cmp(right.0))
            });
            let params = ChordStaggerParams {
                stagger_ticks: *stagger_ticks,
                direction: *direction,
                jitter_ticks: *jitter_ticks,
            };
            let refs: Vec<&MidiNote> = ordered.iter().map(|(_, note)| *note).collect();
            let micros = stagger_micro_offsets(&refs, effective_seed, &params);
            ordered
                .iter()
                .zip(micros.iter())
                .filter(|((_, note), new_micro)| {
                    **new_micro != note.micro_timing_ticks.unwrap_or(0)
                })
                .map(|((note_id, note), new_micro)| NoteOp::SetNoteExpression {
                    note_id: **note_id,
                    new_probability: note.probability,
                    new_ratchet: note.ratchet,
                    new_micro_timing_ticks: Some(*new_micro),
                })
                .collect()
        }
        _ => return Ok(None),
    };
    Ok(Some(expanded))
}

/// 把解析过的操作编译成 [`Op`]（**读文档**补齐撤销载荷，但绝不改文档）。
#[derive(Clone, Debug, PartialEq)]
pub struct ParamEcho {
    /// 命中的泳道（`TrackVolume` / `TrackPan` / `DeviceParam`；
    /// T-FIX-2021034：三条泳道共用同一回显与钳位披露形状）。
    pub lane: &'static str,
    /// 调用方 `ops[]` 里的下标（钳位 warning 归因用）。
    pub op_index: usize,
    /// 目标音轨（逐条 `ops[].trackId` 优先于顶层 `trackId`，与编译口径一致）。
    pub track_id: EntityId,
    /// 命中的设备稳定身份（T-FIX-2020348：slotIndex 形态也回显身份，
    /// 调用方据此核对漂移后是否仍写在预期的设备上；音轨泳道为 `None`）。
    pub device_id: Option<EntityId>,
    /// 设备槽位下标（音轨泳道为 `None`）。
    pub slot_index: Option<usize>,
    /// 命中的参数下标（解析后；音轨泳道为 `None`）。
    pub param_index: Option<usize>,
    /// 命中的参数**规范名**（设备定义里存的原文；音轨泳道为 `None`）。
    pub resolved_param_name: Option<String>,
    /// `delta` 结果越界被钳位时的 (请求值, 实际写入值)；未钳位为 `None`
    /// （ISS-MY9WD7HN-446BE2：钳位必须披露，不静默压平偏移）。
    pub clamped: Option<(f32, f32)>,
    /// 写入前的当前值（T-FIX-2020578：结果值可回读核对）。
    pub previous_value: f32,
    /// 实际写入后的值（钳位后；T-FIX-2020578）。
    pub applied_value: f32,
    /// 相对增量模式下调用方请求的 `delta`（绝对值模式为 `None`；T-FIX-2020578）。
    pub requested_delta: Option<f32>,
}

impl ParamEcho {
    /// 进响应的 JSON 形状（`data.resolvedParams[]` 的一个元素）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut value = serde_json::json!({
            "lane": self.lane,
            "trackId": self.track_id.to_canonical_string(),
            "previousValue": serde_json::json!(f64::from(self.previous_value)),
            "appliedValue": serde_json::json!(f64::from(self.applied_value)),
        });
        if let Some(device_id) = self.device_id {
            value["deviceId"] = Value::from(device_id.to_canonical_string());
        }
        if let Some(slot_index) = self.slot_index {
            value["slotIndex"] = Value::from(slot_index);
        }
        if let Some(param_index) = self.param_index {
            value["paramIndex"] = Value::from(param_index);
        }
        if let Some(name) = &self.resolved_param_name {
            value["resolvedParamName"] = Value::from(name.clone());
        }
        if let Some(delta) = self.requested_delta {
            value["delta"] = serde_json::json!(f64::from(delta));
        }
        if let Some((requested, applied)) = self.clamped {
            value["clamped"] = Value::from(true);
            value["requestedValue"] = serde_json::json!(f64::from(requested));
            value["appliedValue"] = serde_json::json!(f64::from(applied));
        }
        value
    }

    /// T-FIX-2021027 (ISS-MYBOWMSO-B0FEB5): the same clamp as a
    /// `warnings[]` entry. The echo alone sits inside the nested
    /// `resolvedParams` array, which the scalar-fact summary text and
    /// `structuredContent` never carry, so a clamped device delta read
    /// as a plain success with `warnings` empty and
    /// `clampedNoteCount` 0. Warnings are promoted into both surfaces
    /// (`warningCount` / `warningCodes`). T-FIX-2021034: one shared
    /// shape for every lane, carrying `clamped` and `previousValue`
    /// beside the requested and applied values.
    #[must_use]
    pub fn clamp_warning(&self) -> Option<Value> {
        let (requested, applied) = self.clamped?;
        let mut warning = serde_json::json!({
            "code": "setParamDeltaClamped",
            "opIndex": self.op_index,
            // T-FIX-2021190: `opIndex` indexes the caller's submitted
            // `ops[]`, not the proposal's `opSummary` (which holds only
            // effective ops). A delta clamped at the boundary it already
            // sits on is dropped as a no-op, so its submitted index has
            // no `opSummary` entry; `noOp` says that outright instead of
            // leaving a dangling index.
            "opIndexBasis": "submittedOps",
            "noOp": self.previous_value == self.applied_value,
            "lane": self.lane,
            "trackId": self.track_id.to_canonical_string(),
            "clamped": true,
            "previousValue": f64::from(self.previous_value),
            "requestedValue": f64::from(requested),
            "appliedValue": f64::from(applied),
            "message": "setParam delta result left the legal range and was clamped to the boundary",
        });
        if let Some(device_id) = self.device_id {
            warning["deviceId"] = Value::from(device_id.to_canonical_string());
        }
        if let Some(slot_index) = self.slot_index {
            warning["slotIndex"] = Value::from(slot_index);
        }
        if let Some(param_index) = self.param_index {
            warning["paramIndex"] = Value::from(param_index);
        }
        if let Some(name) = &self.resolved_param_name {
            warning["paramName"] = Value::from(name.clone());
        }
        if let Some(delta) = self.requested_delta {
            warning["delta"] = serde_json::json!(f64::from(delta));
        }
        Some(warning)
    }
}

/// Clamp warnings for the clamped setParam echoes in a batch (every lane),
/// bounded like the `resolvedParams` echo: at most
/// [`MAX_CLAMP_WARNINGS`] individual warnings, then one aggregate
/// carrying the true total so a 512-op batch cannot inflate the
/// receipt without bound.
pub const MAX_CLAMP_WARNINGS: usize = 4;

/// Bounded clamp warnings for a batch of setParam echoes.
#[must_use]
pub fn param_echo_clamp_warnings(echoes: &[ParamEcho]) -> Vec<Value> {
    let clamped: Vec<&ParamEcho> = echoes
        .iter()
        .filter(|echo| echo.clamped.is_some())
        .collect();
    // Past the cap, one individual example plus the aggregate keeps the
    // receipt inside its established size bound.
    let individual = if clamped.len() > MAX_CLAMP_WARNINGS {
        1
    } else {
        MAX_CLAMP_WARNINGS
    };
    let mut warnings: Vec<Value> = clamped
        .iter()
        .take(individual)
        .filter_map(|echo| echo.clamp_warning())
        .collect();
    if clamped.len() > MAX_CLAMP_WARNINGS {
        warnings.push(serde_json::json!({
            "code": "setParamDeltaClamped",
            "clamped": true,
            "clampedCount": clamped.len(),
            "opIndexBasis": "submittedOps",
            "submittedOpIndices": clamped.iter().take(4).map(|echo| echo.op_index).collect::<Vec<_>>(),
            "noOpCount": clamped.iter().filter(|echo| echo.previous_value == echo.applied_value).count(),
            "truncated": true,
            "message": "setParam delta results left the legal range and were clamped to the boundary; individual clamp warnings are bounded, see resolvedParams for the bounded per-parameter echo",
        }));
    }
    warnings
}

/// `clipPlacementNotFound` 的 hint：点明摆放身份取 `tracks[].clips` 里各摆放对象
fn clip_placement_not_found_hint(track: &TrackV3, placement_id: &EntityId) -> String {
    const BASE: &str = "摆放身份是 `yeban_query_project` 的 `tracks[].clips` 里各摆放对象的 `id`（又名 `placement_id`），不是材质 `clip_id`";
    let matched: Vec<String> = track
        .clips
        .values()
        .filter(|placement| placement.clip_id == *placement_id)
        .map(|placement| placement.id.to_canonical_string())
        .collect();
    if matched.is_empty() {
        BASE.to_owned()
    } else {
        format!(
            "{BASE}；传入的 `{}` 是材质 `clip_id`，同对象在该轨上的摆放身份：{}",
            placement_id.to_canonical_string(),
            matched.join("、")
        )
    }
}

/// 本次编辑中按**创建时音符集合**展开的整片段变换（transposeClip/quantizeClip/
/// invertClip/retrogradeClip/... 展开成逐音 op）所针对的片段身份集。
/// 紧凑 `ShiftClipNotes` 在施加时读取当前全部音符（新音符会跟随），不在此列。
/// 提案记录此集合，合并时若主线在片段里新增了音符，据此披露新音符不会
/// 跟随变换（ISS-MY7LCO2C-61F3AD）。
#[must_use]
pub(crate) fn expanded_transform_clip_ids(
    ops: &[NoteOp],
    envelope_clip_id: EntityId,
) -> BTreeSet<EntityId> {
    let mut clips = BTreeSet::new();
    for op in ops {
        let mut record = |clip_ids: &Option<Vec<EntityId>>| match clip_ids {
            Some(ids) => clips.extend(ids.iter().copied()),
            None => {
                clips.insert(envelope_clip_id);
            }
        };
        match op {
            NoteOp::TransposeClip { selection, .. } | NoteOp::ShiftClip { selection, .. }
                if !selection.is_empty() =>
            {
                clips.insert(envelope_clip_id);
            }
            NoteOp::QuantizeClip { .. }
            | NoteOp::InvertClip { .. }
            | NoteOp::HumanizeClip { .. }
            | NoteOp::VelocityShapeClip { .. }
            | NoteOp::ChordStaggerClip { .. } => {
                clips.insert(envelope_clip_id);
            }
            NoteOp::ScaleSnapClip { clip_ids, .. }
            | NoteOp::ModeTransformClip { clip_ids, .. }
            | NoteOp::RetrogradeClip { clip_ids, .. } => record(clip_ids),
            _ => {}
        }
    }
    clips
}

/// [`compile`] 的带回显变体（第五份报告 A-3）：除编译出的 `Op` 外，还按出现顺序
pub fn compile_with_param_echoes(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
) -> Result<(Vec<Op>, Vec<ParamEcho>), Fault> {
    let mut echoes = Vec::new();
    let (compiled, _, _) = compile_inner(
        project,
        track_id,
        clip_id,
        ops,
        &[],
        Some(&mut echoes),
        |_, _| false,
        Locale::default(),
    )?;
    Ok((compiled, echoes))
}

/// 同 [`compile_with_param_echoes`]，并携带“当前活跃历史已删除音符”集合。
pub fn compile_with_param_echoes_and_deleted(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    deleted_notes: &BTreeSet<(EntityId, EntityId)>,
) -> Result<(Vec<Op>, Vec<ParamEcho>), Fault> {
    let (compiled, echoes, _, _) =
        compile_with_param_echoes_and_sim(project, track_id, clip_id, ops, |clip, note| {
            deleted_notes.contains(&(*clip, *note))
        })?;
    Ok((compiled, echoes))
}

/// 带参数回显与预模拟工程副本的编译结果（避免重复整库深拷贝与重放）。
pub(crate) type CompiledWithSim = (Vec<Op>, Vec<ParamEcho>, Option<YebanProjectV1>, Vec<usize>);

/// Compiled ops, the simulated project, and the submitted indices of
/// ops dropped as same-value no-ops (T-FIX-2021190).
pub(crate) type CompiledOps = (Vec<Op>, Option<YebanProjectV1>, Vec<usize>);

/// 波纹移位后的段落写回 op（`insertTime` 与 `deleteRange` 共用）：
/// 只改起止 tick，其余字段（名/色等）原样保留。
fn shifted_section_op(section: &SectionV3, start_tick: u64, end_tick: u64) -> Op {
    let mut new_section = section.clone();
    new_section.start_tick = start_tick;
    new_section.end_tick = end_tick;
    Op::SetSection {
        section_id: section.id,
        old_section: Some(section.clone()),
        new_section,
    }
}

/// 编译 `NoteOp` 并同时返回中间模拟后的工程副本（供调用方复用以省去重复深拷贝与重放），
/// 且仅在 `NoteNotFound` 错误分支按需查询活跃历史删除集。
pub(crate) fn compile_with_param_echoes_and_sim(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    is_deleted_in_history: impl FnMut(&EntityId, &EntityId) -> bool,
) -> Result<CompiledWithSim, Fault> {
    compile_with_param_echoes_and_sim_attributed(
        project,
        track_id,
        clip_id,
        ops,
        &[],
        is_deleted_in_history,
    )
}

/// [`compile_with_param_echoes_and_sim`] with per-op [`OpOrigin`]s
/// (parallel to `ops`; empty = identity) for error attribution.
pub(crate) fn compile_with_param_echoes_and_sim_attributed(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    origins: &[OpOrigin],
    is_deleted_in_history: impl FnMut(&EntityId, &EntityId) -> bool,
) -> Result<CompiledWithSim, Fault> {
    compile_with_param_echoes_and_sim_attributed_locale(
        project,
        track_id,
        clip_id,
        ops,
        origins,
        is_deleted_in_history,
        Locale::default(),
    )
}

/// [`compile_with_param_echoes_and_sim_attributed`] with the session
/// locale for localized error detail (T-FIX-2020902: track delay/tune).
pub(crate) fn compile_with_param_echoes_and_sim_attributed_locale(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    origins: &[OpOrigin],
    is_deleted_in_history: impl FnMut(&EntityId, &EntityId) -> bool,
    locale: Locale,
) -> Result<CompiledWithSim, Fault> {
    let mut echoes = Vec::new();
    let (compiled, simulated, no_op_op_indices) = compile_inner(
        project,
        track_id,
        clip_id,
        ops,
        origins,
        Some(&mut echoes),
        is_deleted_in_history,
        locale,
    )?;
    Ok((compiled, echoes, simulated, no_op_op_indices))
}

/// 把一批 [`NoteOp`] 编译成模型 `Op`（错误表见 [`compile_inner`]）。
pub fn compile(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
) -> Result<Vec<Op>, Fault> {
    let (compiled, _, _) = compile_inner(
        project,
        track_id,
        clip_id,
        ops,
        &[],
        None,
        |_, _| false,
        Locale::default(),
    )?;
    Ok(compiled)
}

/// [`compile`] with per-op [`OpOrigin`]s for error attribution.
pub fn compile_attributed(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    origins: &[OpOrigin],
) -> Result<Vec<Op>, Fault> {
    let (compiled, _, _) = compile_inner(
        project,
        track_id,
        clip_id,
        ops,
        origins,
        None,
        |_, _| false,
        Locale::default(),
    )?;
    Ok(compiled)
}

/// Master 主总线判定（mute/solo/polarity 开关守卫、`removeTrack` 与
/// `import_audio` 摆放守卫共用同一份）：身份是工程的
/// `master_bus_track_id`，或轨类型本身是 Master（后者兜住身份对不上/
/// 多余 Master 轨的存量工程，同样不能静默生效）。
pub(crate) fn is_master_bus_track(
    project: &YebanProjectV1,
    track_id: EntityId,
    track: &TrackV3,
) -> bool {
    track.kind == yeban_model::TrackKind::Master
        || (!track_id.is_nil() && track_id == project.master_bus_track_id)
}

/// 非内容轨摆放守卫（`import_audio` 目标、`edit_notes` placement `add`/
/// create 摆放、`duplicateClip` 摆放、鼓型生成目标共用同一份）：
/// Master 与 AuxReturn 是 bus 不是 clip lane，摆上去的片段绕过轨道
/// 混音/静音/独奏/路由直接发声（ISS-MY8N4WII-9D999C /
/// ISS-MY8NW9UV-FC7FBB）。规划期响亮拒绝 ⇒ 整批原子、无副作用；
/// 内容轨只有 Midi/Audio 两种，其余 kind 一律在此拒绝。
pub(crate) fn reject_non_content_placement_target(
    project: &YebanProjectV1,
    track_id: EntityId,
    track: &TrackV3,
) -> Result<(), Fault> {
    if is_master_bus_track(project, track_id, track) {
        return Err(fault_json!(invalid_param, format!(
                "Master 主总线轨 `{track_id}` 不能摆放片段：Master 是 bus 不是 clip lane，\
                 摆上去会绕过轨道混音/静音/独奏/路由直接发声；整批已原子拒绝，未改任何状态"
            ), "reason": "masterBusTrackCannotReceiveClips",
                "trackId": track_id.to_canonical_string(),
                "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
                "trackKind": "Master",
                "stateChanged": false,
                "hint": "把 `trackId` 换成普通音频轨（内容轨 Midi/Audio）的 id 后重试（音轨身份由 `yeban_query_project` 的 `tracks` 报出）；只想登记素材就去掉 `trackId` 只入 clip_pool"));
    }
    if track.kind == TrackKind::AuxReturn {
        return Err(fault_json!(invalid_param, format!(
                "AuxReturn 辅助返回轨 `{track_id}` 不能摆放片段：AuxReturn 是 bus 不是 clip lane，\
                 摆上去会绕过轨道混音/静音/独奏/路由直接发声；整批已原子拒绝，未改任何状态"
            ), "reason": "auxReturnTrackCannotHoldPlacement",
                "trackId": track_id.to_canonical_string(),
                "trackKind": "AuxReturn",
                "stateChanged": false,
                "hint": "把 `trackId` 换成普通音频轨（内容轨 Midi/Audio）的 id 后重试（音轨身份由 `yeban_query_project` 的 `tracks` 报出）；只想登记素材就去掉 `trackId` 只入 clip_pool"));
    }
    Ok(())
}

fn require_track<'a>(
    project: &'a YebanProjectV1,
    track_id: impl std::borrow::Borrow<EntityId>,
    reason: &'static str,
    detail: &str,
) -> Result<&'a yeban_model::TrackV3, Fault> {
    let track_id = *track_id.borrow();
    project.track(&track_id).map_err(|_| {
        fault_json!(entity_not_found, format!("工程里没有身份 {track_id} 的音轨, {detail}"), "trackId": track_id.to_canonical_string(),
                "reason": reason,
                "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出",)
    })
}

/// `duplicateTrack` explicitly does not copy placement cues (cue names and
/// numbers are project-unique); disclose the dropped cues instead of silently
/// losing them (`ISS-MYCL70FL-3AE2B8`).
pub(crate) fn duplicate_track_cue_warnings(project: &YebanProjectV1, ops: &[NoteOp]) -> Vec<Value> {
    let mut warnings = Vec::new();
    for op in ops {
        let NoteOp::DuplicateTrack { track_id, .. } = op else {
            continue;
        };
        let cues = project.placement_cues_on_track(track_id);
        if cues.is_empty() {
            continue;
        }
        let samples: Vec<Value> = cues
            .iter()
            .take(8)
            .map(|(placement_id, cue)| {
                serde_json::json!({
                    "placementId": placement_id.to_canonical_string(),
                    "name": cue.name,
                    "number": cue.number,
                    "notes": cue.notes,
                    "standby": cue.standby,
                })
            })
            .collect();
        warnings.push(serde_json::json!({
            "code": "placementCueNotCopied",
            "trackId": track_id.to_canonical_string(),
            "count": cues.len(),
            "cues": samples,
            "truncated": cues.len() > samples.len(),
            "omittedCount": cues.len().saturating_sub(samples.len()),
            "message": "duplicateTrack 不复制摆放 cue（cue 名称/编号在工程内唯一）；副本轨上的摆放没有 cue，如需请显式 setPlacementCue",
        }));
    }
    warnings
}

/// Build a fresh MIDI clip containing only the content at/after `skip_ticks`
/// relative to the source clip origin, shifted left so the new placement at
/// `start_tick` plays the surviving tail (deleteRange split/cross-right fix,
/// ISS-MYCBB42G-B2AB2B). Crossing notes keep their tail; fresh note ids avoid
/// cross-clip id collisions.
fn shifted_midi_clip_after_skip(
    project: &YebanProjectV1,
    source_clip_id: EntityId,
    skip_ticks: u64,
    seed_prefix: &str,
    fresh: &mut dyn FnMut(&str) -> EntityId,
) -> Result<Option<(EntityId, ClipPoolEntry)>, Fault> {
    let Some(entry) = project.clip_pool.get(&source_clip_id) else {
        return Ok(None);
    };
    let ClipContent::Midi { notes } = &entry.content else {
        return Ok(None);
    };
    let mut trimmed = BTreeMap::new();
    for note in notes.values() {
        let note_end = note.start_tick.saturating_add(note.duration_ticks);
        if note_end <= skip_ticks {
            continue;
        }
        let mut copy = note.clone();
        if copy.start_tick >= skip_ticks {
            copy.start_tick -= skip_ticks;
        } else {
            let cut = skip_ticks - copy.start_tick;
            copy.start_tick = 0;
            copy.duration_ticks = note_end - skip_ticks;
            if !copy.pitch_bend_curve.is_empty() {
                copy.pitch_bend_curve = copy
                    .pitch_bend_curve
                    .iter()
                    .filter_map(|&(tick, cents)| (tick >= cut).then_some((tick - cut, cents)))
                    .collect();
            }
            if let Some(slide) = &mut copy.slide {
                slide.duration_ticks = slide.duration_ticks.min(copy.duration_ticks);
            }
        }
        let new_note_id = fresh(&format!(
            "{seed_prefix}:note:{}",
            note.id.to_canonical_string()
        ));
        copy.id = new_note_id;
        trimmed.insert(new_note_id, copy);
    }
    let new_clip_id = fresh(&format!("{seed_prefix}:clip"));
    Ok(Some((
        new_clip_id,
        ClipPoolEntry {
            id: new_clip_id,
            name: entry.name.clone(),
            content: ClipContent::Midi { notes: trimmed },
        },
    )))
}

/// 编译 `deleteRange`：把多轨区间删除关缝展开为一次原子 `Op::Batch` 的模型操作。
///
/// 语义（`[start_tick, end_tick)`，`delta = end - start`）：
/// - 轨集合缺省 = `project.tracks` 全部轨；显式 `trackIds` 逐条校验存在且不得重复；
/// - 摆放：完全在区间前不动；跨越左边界保留左段并裁短；起点在区间内且越过右边界
///   平移到 `start_tick` 并按 `end_tick` 后剩余长度裁短（音频推进 `source_start_samples`）；
///   跨越整个区间拆成左段（保留原摆放身份）+ 右段（确定性新身份，起点 `start_tick`）；
///   完全在区间内删除；起点 ≥ `end_tick` 的后续摆放前移 `delta` 关缝；
/// - 自动化：所选轨的每个泳道删除区间内点，`tick >= end_tick` 的点前移 `delta`；
/// - `sections`：删除区间内段落/裁短跨边界段落/后续段落前移 `delta`。
fn compile_delete_range(
    project: &YebanProjectV1,
    start_tick: u64,
    end_tick: u64,
    track_ids: Option<&[EntityId]>,
) -> Result<Vec<Op>, Fault> {
    use yeban_model::project::MAX_TIMELINE_TICK;

    if start_tick > MAX_TIMELINE_TICK {
        return Err(fault_json!(out_of_range,
            format!("`deleteRange.startTick` 越界: {start_tick} > {MAX_TIMELINE_TICK}（工程时间轴上限）"),
            "field": "startTick",
            "reason": "deleteRangeTickOutOfRange",
            "value": start_tick,
            "max": MAX_TIMELINE_TICK,
            "hint": format!("tick 须在 0..={MAX_TIMELINE_TICK} 内（960 PPQ）；检查 startTick 后重试，本次未修改工程")));
    }
    if end_tick > MAX_TIMELINE_TICK {
        return Err(fault_json!(out_of_range,
            format!("`deleteRange.endTick` 越界: {end_tick} > {MAX_TIMELINE_TICK}（工程时间轴上限）"),
            "field": "endTick",
            "reason": "deleteRangeTickOutOfRange",
            "value": end_tick,
            "max": MAX_TIMELINE_TICK,
            "hint": format!("tick 须在 0..={MAX_TIMELINE_TICK} 内（960 PPQ）；检查 endTick 后重试，本次未修改工程")));
    }
    if start_tick == end_tick {
        return Err(fault_json!(invalid_param,
            format!("`deleteRange` 区间为空: startTick={start_tick}, endTick={end_tick}；必须 startTick < endTick"),
            "field": "endTick",
            "reason": "emptyDeleteRange",
            "startTick": start_tick,
            "endTick": end_tick,
            "hint": "把 endTick 设为大于 startTick 的 tick 值后重试（例如删除 1 小节 = +3840 tick @960 PPQ）；本次未修改工程"));
    }
    if start_tick > end_tick {
        return Err(fault_json!(invalid_param,
            format!("`deleteRange` 区间反向: startTick={start_tick} > endTick={end_tick}；必须 startTick < endTick"),
            "field": "endTick",
            "reason": "invertedDeleteRange",
            "startTick": start_tick,
            "endTick": end_tick,
            "hint": "交换 startTick/endTick 或修正为 startTick < endTick 后重试；本次未修改工程"));
    }
    let delta = end_tick - start_tick;
    // 共用 insertTime 的波纹平移 helper（负 delta、带越界响亮拒绝），
    // 不再裸减法。delta <= MAX_TIMELINE_TICK，i64 转换不溢出。
    let shift = |tick: u64, field: &str| {
        ripple_shift_tick(DELETE_RANGE_KIND, tick, -(delta as i64), field, start_tick)
    };
    let selected: Vec<EntityId> = match track_ids {
        None => project.tracks.keys().copied().collect(),
        Some(ids) => {
            let mut seen = BTreeSet::new();
            for id in ids {
                if !seen.insert(*id) {
                    return Err(fault_json!(invalid_param,
                        format!("`deleteRange.trackIds` 含重复音轨 id: {id}"),
                        "field": "trackIds",
                        "reason": "duplicateTrackId",
                        "trackId": id.to_canonical_string(),
                        "hint": "去掉重复的 trackId 后重试；本次未修改工程"));
                }
            }
            let unknown: Vec<String> = ids
                .iter()
                .filter(|id| !project.tracks.contains_key(id))
                .map(EntityId::to_canonical_string)
                .collect();
            if !unknown.is_empty() {
                let known: Vec<String> = project
                    .tracks
                    .keys()
                    .map(EntityId::to_canonical_string)
                    .collect();
                return Err(fault_json!(entity_not_found,
                    format!("`deleteRange.trackIds` 含未知音轨 id: {}", unknown.join(", ")),
                    "reason": "unknownTrackId",
                    "unknownTrackIds": unknown,
                    "knownTrackIds": known,
                    "hint": "音轨身份由 `yeban_query_project` 的 `tracks` 报出；删除未知 id 或改用实际轨 id 后重试，本次未修改工程"));
            }
            ids.to_vec()
        }
    };

    // ISS-MYADPHWG-FF89EE: sections are global timeline objects. Only a
    // global ripple (trackIds omitted/null, or naming every track) may move
    // them; a proper trackIds subset ripples just the selected tracks and
    // leaves sections (and unselected tracks) in place, otherwise section
    // boundaries drift away from unselected placements. The subset case is
    // disclosed via `deleteRangeSectionsNotRippled` (delete_range_warnings).
    let global_ripple = track_ids.is_none() || selected.len() == project.tracks.len();

    let mut ops: Vec<Op> = Vec::new();
    let mut used_ids: Option<std::collections::HashSet<EntityId>> = None;
    let fresh_split_id =
        |used_ids: &mut Option<std::collections::HashSet<EntityId>>, seed: &str| -> EntityId {
            let ids = used_ids.get_or_insert_with(|| collect_all_entity_ids(project));
            let mut salt = 0_u64;
            loop {
                let candidate = deterministic_id(&format!("delete-range:{seed}:{salt}"));
                if ids.insert(candidate) {
                    return candidate;
                }
                salt = salt.saturating_add(1);
            }
        };
    let per_tick = yeban_model::time_math::samples_per_tick(
        project.bpm,
        yeban_model::PPQ,
        project.sample_rate().hz(),
    );
    let frames_between = |from_tick: u64, to_tick: u64| -> u64 {
        yeban_model::time_math::tick_to_sample(to_tick, per_tick)
            .unwrap_or(0)
            .saturating_sub(
                yeban_model::time_math::tick_to_sample(from_tick, per_tick).unwrap_or(0),
            )
    };

    for track_id in &selected {
        let track = project
            .track(track_id)
            .map_err(|error| from_model("音轨查找", &error))?;
        let placements: Vec<ClipPlacement> = track.clips.values().copied().collect();
        for placement in placements {
            let p_start = placement.start_tick;
            let p_end = p_start.saturating_add(placement.duration_ticks);
            if p_end <= start_tick {
                continue;
            }
            if p_start >= end_tick {
                let new_start = shift(p_start, "placement.startTick")?;
                ops.push(Op::MoveClipPlacement {
                    track_id: *track_id,
                    placement_id: placement.id,
                    old_start_tick: p_start,
                    new_start_tick: new_start,
                });
                continue;
            }
            if project.take_groups.contains_key(&placement.id) {
                return Err(fault_json!(invalid_param,
                    format!("摆放 {} 带多 take 组且与删除区间相交，deleteRange 暂不支持切分 take 组；整批已原子拒绝，工程未修改", placement.id),
                    "field": "trackIds",
                    "reason": "takeGroupBlocksDeleteRange",
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement.id.to_canonical_string(),
                    "hint": "先拆组/取消 take 组，或改用不带 take 组的普通摆放后再调用 deleteRange；本次未修改工程"));
            }
            let is_audio = project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }));
            if p_start >= start_tick && p_end <= end_tick {
                ops.push(Op::RemoveClipPlacement {
                    track_id: *track_id,
                    placement_id: placement.id,
                    previous_placement: placement,
                    previous_cue: project.placement_cues.get(&placement.id).cloned(),
                });
            } else if p_start < start_tick && p_end <= end_tick {
                let new_duration = start_tick - p_start;
                ops.push(Op::SetClipPlacementDuration {
                    track_id: *track_id,
                    placement_id: placement.id,
                    old_duration_ticks: placement.duration_ticks,
                    new_duration_ticks: new_duration,
                });
            } else if p_start >= start_tick && p_end > end_tick {
                let new_duration = p_end - end_tick;
                if !is_audio && p_start < end_tick {
                    let seed = format!(
                        "delete-range:{}:{}:{}:{}:right",
                        track_id.to_canonical_string(),
                        placement.id.to_canonical_string(),
                        start_tick,
                        end_tick
                    );
                    let mut fresh = |seed: &str| fresh_split_id(&mut used_ids, seed);
                    if let Some((new_clip_id, clip)) = shifted_midi_clip_after_skip(
                        project,
                        placement.clip_id,
                        end_tick - p_start,
                        &seed,
                        &mut fresh,
                    )? {
                        ops.push(Op::AddClip { clip });
                        ops.push(Op::SetClipTakes {
                            track_id: *track_id,
                            placement_id: placement.id,
                            old_clip_id: placement.clip_id,
                            new_clip_id,
                            old_group: None,
                            new_group: None,
                        });
                    }
                }
                ops.push(Op::MoveClipPlacement {
                    track_id: *track_id,
                    placement_id: placement.id,
                    old_start_tick: p_start,
                    new_start_tick: start_tick,
                });
                ops.push(Op::SetClipPlacementDuration {
                    track_id: *track_id,
                    placement_id: placement.id,
                    old_duration_ticks: placement.duration_ticks,
                    new_duration_ticks: new_duration,
                });
                if is_audio {
                    let old_source = placement.source_start_samples;
                    let new_source = old_source
                        .unwrap_or(0)
                        .saturating_add(frames_between(p_start, end_tick));
                    if Some(new_source) != old_source {
                        ops.push(Op::SetClipPlacementSourceStart {
                            track_id: *track_id,
                            placement_id: placement.id,
                            old_source_start_samples: old_source,
                            new_source_start_samples: Some(new_source),
                        });
                    }
                }
            } else {
                // p_start < start_tick && p_end > end_tick: spans both boundaries.
                let left_duration = start_tick - p_start;
                let right_duration = p_end - end_tick;
                ops.push(Op::SetClipPlacementDuration {
                    track_id: *track_id,
                    placement_id: placement.id,
                    old_duration_ticks: placement.duration_ticks,
                    new_duration_ticks: left_duration,
                });
                let split_seed = format!(
                    "{}:{}:{}:{}",
                    track_id.to_canonical_string(),
                    placement.id.to_canonical_string(),
                    start_tick,
                    end_tick
                );
                let mut right = placement;
                right.id = fresh_split_id(&mut used_ids, &format!("{split_seed}:placement"));
                right.start_tick = start_tick;
                right.duration_ticks = right_duration;
                if is_audio {
                    right.source_start_samples = Some(
                        right
                            .source_start_samples
                            .unwrap_or(0)
                            .saturating_add(frames_between(p_start, end_tick)),
                    );
                } else {
                    let mut fresh = |seed: &str| fresh_split_id(&mut used_ids, seed);
                    if let Some((new_clip_id, clip)) = shifted_midi_clip_after_skip(
                        project,
                        placement.clip_id,
                        end_tick - p_start,
                        &split_seed,
                        &mut fresh,
                    )? {
                        ops.push(Op::AddClip { clip });
                        right.clip_id = new_clip_id;
                    }
                }
                ops.push(Op::AddClipPlacement {
                    track_id: *track_id,
                    placement: right,
                });
            }
        }
        for lane in track.automation_lanes.values() {
            let mut changed = false;
            let mut points = BTreeMap::new();
            for (point_id, point) in &lane.points {
                let mut shifted = *point;
                if shifted.tick >= start_tick && shifted.tick < end_tick {
                    changed = true;
                    continue;
                }
                if shifted.tick >= end_tick {
                    shifted.tick = shift(shifted.tick, "automation.tick")?;
                    changed = true;
                }
                points.insert(*point_id, shifted);
            }
            if !changed {
                continue;
            }
            let mut updated = lane.clone();
            updated.points = points;
            if updated.is_implicit() {
                if !lane.is_implicit() {
                    ops.push(Op::RemoveAutomationLane {
                        target: lane.target,
                        previous_lane: lane.clone(),
                    });
                }
            } else {
                ops.push(Op::SetAutomationLane {
                    target: lane.target,
                    old_lane: Some(lane.clone()),
                    new_lane: updated,
                });
            }
        }
    }

    for section in project.sections.values() {
        if !global_ripple {
            break;
        }
        let s_start = section.start_tick;
        let s_end = section.end_tick;
        if s_end <= start_tick {
            continue;
        }
        if s_start >= end_tick {
            ops.push(shifted_section_op(
                section,
                shift(s_start, "section.startTick")?,
                shift(s_end, "section.endTick")?,
            ));
            continue;
        }
        if s_start >= start_tick && s_end <= end_tick {
            ops.push(Op::RemoveSection {
                section_id: section.id,
                previous_section: section.clone(),
            });
            continue;
        }
        let (new_start, new_end) = if s_start < start_tick {
            (
                s_start,
                if s_end <= end_tick {
                    start_tick
                } else {
                    shift(s_end, "section.endTick")?
                },
            )
        } else {
            // s_start >= start_tick && s_start < end_tick && s_end > end_tick.
            (start_tick, shift(s_end, "section.endTick")?)
        };
        ops.push(shifted_section_op(section, new_start, new_end));
    }
    if ops.is_empty() {
        // ISS-MYADPHWG-FF89EE: a range that hits nothing on the selected
        // tracks (and, for a subset, no longer rewrites sections either)
        // must not silently succeed/commit as a no-op.
        return Err(fault_json!(invalid_param,
            format!("`deleteRange` 区间 [{start_tick}, {end_tick}) 在所选 {} 条轨上零命中（无摆放/自动化{}被删除或平移），未修改工程",
                selected.len(),
                if global_ripple { "/段落" } else { "" }),
            "field": "trackIds",
            "reason": "deleteRangeNoEffect",
            "startTick": start_tick,
            "endTick": end_tick,
            "selectedTrackCount": selected.len(),
            "globalRipple": global_ripple,
            "hint": "确认区间与 trackIds 覆盖确有内容（yeban_query_project 查 placements/sections）；全局波纹段落须省略 trackIds 或列全全部轨"));
    }
    Ok(ops)
}

/// Compile one `setParam` op against the simulated project state.
/// Extracted so batch compilation can collect every bad `setParam` op
/// instead of aborting at the first (T-FIX-2020349).
fn compile_set_param(
    project: &YebanProjectV1,
    envelope_track_id: &EntityId,
    lane: &StaticLane,
    value: f32,
    delta: bool,
    op_track_id: Option<EntityId>,
) -> Result<(Op, Option<ParamEcho>), Fault> {
    let target_track = op_track_id.unwrap_or(*envelope_track_id);
    if let Some(op_id) = op_track_id
        && project.track(&op_id).is_err()
    {
        // 归因必须指向调用方实际写错的 `ops[].trackId`（不是顶层有效轨；
        // ISS-MYA30JLQ-B246A5：旧报文 detail 点名 op 的坏 id，received 却
        // 被恢复层回填成顶层 `trackId`）。
        return Err(fault_json!(track_not_found, format!(
                "工程里没有身份 `{op_id}` 的音轨（来自 ops[].trackId）"
            ), "reason": "trackNotFound",
                "field": "trackId",
                "trackId": op_id.to_canonical_string(),
                "received": op_id.to_canonical_string(),
                "hint": "音轨身份由 `yeban_query_project` 的 tracks 报出；省略 ops[].trackId 可回退顶层 trackId",));
    }
    // Resolve the device address first so the effective value (absolute, or
    // current + delta read from the simulated project, which already
    // reflects earlier ops in this batch) is what every range check below
    // validates. Absolute out-of-range values reject the whole batch
    // atomically through the collected setParam failures. A delta whose
    // result leaves the range clamps to the boundary instead
    // (ISS-MY9WD7HN-446BE2) and the clamp is disclosed in the echo /
    // warnings, so per-instance offsets are never flattened by stealth.
    let (lane, resolved_param_name, expanded_params) = match lane {
        StaticLane::DeviceParam {
            slot_index,
            device_id,
            param_index,
            param_name,
        } => {
            let (resolved_lane, name, expanded) = resolve_set_param_device(
                project,
                target_track,
                *slot_index,
                *device_id,
                *param_index,
                param_name.as_deref(),
            )?;
            (resolved_lane, Some(name), expanded)
        }
        other => (other.clone(), None, None),
    };
    let device_address = match &lane {
        StaticLane::DeviceParam {
            slot_index,
            device_id,
            param_index,
            ..
        } => Some((
            slot_index.expect("解析后的 DeviceParam 槽位必然已定"),
            device_id.expect("解析后的 DeviceParam 身份必然已定"),
            *param_index,
        )),
        _ => None,
    };
    let lane_name = match &lane {
        StaticLane::TrackVolume => "TrackVolume",
        StaticLane::TrackPan => "TrackPan",
        StaticLane::DeviceParam { .. } => "DeviceParam",
    };
    let target = lane.target(target_track);
    // 补写路径下目标参数尚未实例化，旧值 = 契约缺省（引擎回退值），
    // delta 也以它为基数；已存参数照旧读模拟工程现值。
    let old_val = match (&expanded_params, device_address) {
        (Some(expanded), Some((_, _, Some(index)))) => expanded[index].value,
        _ => target
            .static_value(project)
            .map_err(|error| from_model("static value read", &error))?,
    };
    let context = if delta {
        format!("（当前值 {old_val} + delta {value}）")
    } else {
        String::new()
    };
    let requested_delta = delta.then_some(value);
    let value = if delta { old_val + value } else { value };
    if !value.is_finite() {
        return Err(fault_json!(invalid_param, format!(
            "`{SET_PARAM_KIND}` 的目标值不是有限数{context}"
        ), "field": if delta { SET_PARAM_DELTA_FIELD } else { SET_PARAM_VALUE_FIELD },
            "reason": "paramValueOutOfRange",
            "currentValue": old_val,));
    }
    // ISS-MY9WD7HN-446BE2: delta 结果越界钳位到边界（绝对值越界仍在
    // 下面的范围校验里整批拒绝）。钳位事实随 echo / warnings 披露。
    let mut clamped: Option<(f32, f32)> = None;
    let value = if delta {
        let range = if device_address.is_some() {
            let name = resolved_param_name.as_deref().unwrap_or_default();
            crate::effect_params::recognise(name)
                .map(|(_, spec)| (spec.min, spec.max))
                .or_else(|| builtin_instrument_param_range(name).map(|(min, max, _)| (min, max)))
        } else {
            track_level_param_range(target).map(|range| (range.min, range.max))
        };
        match range {
            Some((min, max)) if !(min..=max).contains(&f64::from(value)) => {
                #[allow(clippy::cast_possible_truncation)]
                let applied = f64::from(value).clamp(min, max) as f32;
                clamped = Some((value, applied));
                applied
            }
            _ => value,
        }
    } else {
        value
    };
    let echo: Option<ParamEcho>;
    if let Some((slot_index, device_id, param_index)) = device_address {
        let resolved_param_name = resolved_param_name
            .as_deref()
            .expect("DeviceParam 泳道必然带解析后的参数名");
        if let Ok(track) = project.track(&target_track)
            && let Some(device) = track.devices.get(slot_index)
            && device.kind == DeviceKind::InternalInstrument
        {
            reject_instrument_effect_only_params(&[ParameterValue {
                name: resolved_param_name.to_owned(),
                value,
                unit: None,
                param_id: None,
            }])?;
        }
        if let Some((_, spec)) = crate::effect_params::recognise(resolved_param_name) {
            let val_f64 = f64::from(value);
            if !(spec.min..=spec.max).contains(&val_f64) {
                return Err(fault_json!(
                    invalid_param,
                    format!(
                        "设备参数 `{resolved_param_name}` 超出合法范围 {}..={}{}, 实际收到 {val_f64}{context}",
                        spec.min, spec.max, spec.unit
                    ),
                    "field": "value",
                    "paramName": resolved_param_name,
                    "min": spec.min,
                    "max": spec.max,
                    "received": val_f64,
                    "reason": "deviceParamOutOfRange",
                ));
            }
        }
        validate_builtin_instrument_param(resolved_param_name, value)?;
        validate_discrete_effect_param(resolved_param_name, value)?;
        if let Some(edit_index) = param_index
            && let Ok(track) = project.track(&target_track)
            && let Some(device) = track.devices.get(slot_index)
            && drum_note_param_canonical_name(resolved_param_name).is_some()
        {
            let mut candidate = device.params.clone();
            if let Some(slot) = candidate.get_mut(edit_index) {
                slot.value = value;
            }
            reject_drum_note_map_collision(&candidate, None)?;
        }
        echo = Some(ParamEcho {
            lane: lane_name,
            op_index: 0,
            track_id: target_track,
            device_id: Some(device_id),
            slot_index: Some(slot_index),
            param_index: Some(param_index.expect("解析后的 DeviceParam 下标必然已定")),
            resolved_param_name: Some(resolved_param_name.to_owned()),
            clamped,
            previous_value: old_val,
            applied_value: value,
            requested_delta,
        });
    } else {
        // TrackVolume / TrackPan: 绝对值越界响亮拒绝；delta 已在上面钳位。
        // 拒绝时由统一 helper 披露 lane/min/max/received/currentValue，
        // 恢复层才能生成与设备参数一致的修正模板。
        validate_track_level_param(target, value, requested_delta, old_val)?;
        // T-FIX-2021034: track lanes echo through the same ParamEcho as
        // device params (value and delta modes alike), so a clamped
        // TrackVolume / TrackPan delta fills resolvedParams and warns
        // with clamped + previousValue instead of an empty echo.
        echo = Some(ParamEcho {
            lane: lane_name,
            op_index: 0,
            track_id: target_track,
            device_id: None,
            slot_index: None,
            param_index: None,
            resolved_param_name: None,
            clamped,
            previous_value: old_val,
            applied_value: value,
            requested_delta,
        });
    }
    if let (Some(mut expanded), Some((slot_index, device_id, Some(index)))) =
        (expanded_params, device_address)
    {
        expanded[index].value = value;
        let old_params = project
            .track(&target_track)
            .map_err(|error| from_model("track lookup", &error))?
            .devices[slot_index]
            .params
            .clone();
        return Ok((
            Op::SetDeviceParams {
                track_id: target_track,
                slot_index,
                device_id,
                old_params,
                new_params: expanded,
            },
            echo,
        ));
    }
    Ok((
        Op::SetParam {
            target,
            old_val,
            new_val: value,
        },
        echo,
    ))
}

/// 同值写入判据（唯一口径）：写入值与当前值完全相同 ⇒ 不产生历史提交、
/// 不推进 revision、不触发下游缓存失效（ISS-MY7ONQ4P-4E1EB5）。
fn op_is_same_value(op: &Op) -> bool {
    match op {
        Op::SetTempo { old_bpm, new_bpm } => old_bpm == new_bpm,
        Op::SetTimeSignature {
            old_time_signature,
            new_time_signature,
        } => old_time_signature == new_time_signature,
        Op::SetKeySignature {
            old_key_signature,
            new_key_signature,
        } => old_key_signature == new_key_signature,
        Op::SetTempoPoint {
            old_bpm, new_bpm, ..
        } => old_bpm == new_bpm,
        Op::SetTimeSignaturePoint {
            old_time_signature,
            new_time_signature,
            ..
        } => old_time_signature == new_time_signature,
        Op::SetClipAudioTransform {
            old_stretch_ratio,
            old_pitch_shift_cents,
            new_stretch_ratio,
            new_pitch_shift_cents,
            ..
        } => {
            old_stretch_ratio == new_stretch_ratio && old_pitch_shift_cents == new_pitch_shift_cents
        }
        Op::SetClipAudioExtras {
            old_reverse,
            old_pan,
            old_send_db,
            new_reverse,
            new_pan,
            new_send_db,
            ..
        } => old_reverse == new_reverse && old_pan == new_pan && old_send_db == new_send_db,
        // ISS-MXSPJ7BK-D2A769: include SetNoteExpression so identical expression writes are treated as no-op.
        Op::SetNoteExpression {
            old_probability,
            old_ratchet,
            old_micro_timing_ticks,
            new_probability,
            new_ratchet,
            new_micro_timing_ticks,
            ..
        } => {
            old_probability == new_probability
                && old_ratchet == new_ratchet
                && old_micro_timing_ticks == new_micro_timing_ticks
        }
        // T-FIX-2020578：setParam delta=0（或绝对值等于当前值）不再空转建提交，
        // 走既有 noOpCount / noOp warning / applied:false 披露。
        Op::SetParam {
            old_val, new_val, ..
        } => old_val == new_val,
        Op::SetDeviceParams {
            old_params,
            new_params,
            ..
        } => old_params == new_params,
        // T-FIX-2021009：setPlacementCue 同值重复或清已空字段走
        // no-op 口径，不建提交/提案（此前同值报 CONFLICT、更早造
        // phantom 历史）。清除不存在的 cue（old/new 同为 None）自
        // T-FIX-2021429 起在编译层响亮拒绝，不再到达此处。
        Op::SetClipPlacementCue {
            old_cue, new_cue, ..
        } => old_cue == new_cue,
        // T-FIX-2021046：setRoutingGain 同值重写（含从未设增益的边
        // null→null）走同一 no-op 口径，不造提案/merge 双提交、不占
        // undo 栈；Option<f32> 等值即同值（-0.0 与 0.0 同为单位增益）。
        Op::SetRoutingGain {
            old_gain_db,
            new_gain_db,
            ..
        } => old_gain_db == new_gain_db,
        // T-FIX-2021051：moveDevice 原地重排（fromSlot == toSlot）与
        // setDeviceBypassed 同值重写走同一 no-op 口径，不造提案/merge
        // 双提交、不占 undo 栈；槽位越界仍在编译层先行响亮拒绝。
        Op::MoveDevice {
            from_slot, to_slot, ..
        } => from_slot == to_slot,
        Op::SetDeviceBypassed {
            old_bypassed,
            new_bypassed,
            ..
        } => old_bypassed == new_bypassed,
        // T-FIX-2021094：setTransportConfig 同值重写走同一 no-op 口径，
        // 不造提案/merge 双提交、不占 undo 栈。编译层已把省略的
        // metronomeVolume 与 punch/cycle/playhead 继承进 new_config，
        // 故整配置等值即同值；越界载荷仍在解析层先行响亮拒绝。
        Op::SetTransportConfig {
            old_config,
            new_config,
        } => old_config == new_config,
        // ISS-MYC9CIX1-E9D758 / ISS-MYBOIT3Q-1CA133：绝对写入的同值重写
        // （setClipGain / setTrackName / setClipName / setTrackMute /
        // setClipPlacementMuted 等）同样不产生空撤销步，走 noOpCount /
        // noOp warning 的既有披露口径。
        Op::SetClipName {
            old_name, new_name, ..
        } => old_name == new_name,
        Op::SetClipGain {
            old_gain_db,
            new_gain_db,
            ..
        } => old_gain_db == new_gain_db,
        Op::SetClipAsset {
            old_asset,
            new_asset,
            ..
        } => old_asset == new_asset,
        Op::SetTrackName {
            old_name, new_name, ..
        } => old_name == new_name,
        Op::SetTrackMute {
            old_mute, new_mute, ..
        } => old_mute == new_mute,
        Op::SetTrackSolo {
            old_solo, new_solo, ..
        } => old_solo == new_solo,
        Op::SetTrackSoloSafe {
            old_solo_safe,
            new_solo_safe,
            ..
        } => old_solo_safe == new_solo_safe,
        Op::SetTrackColor {
            old_color,
            new_color,
            ..
        } => old_color == new_color,
        Op::SetTrackFolder {
            old_folder,
            new_folder,
            ..
        } => old_folder == new_folder,
        Op::SetTrackCollapsed {
            old_collapsed,
            new_collapsed,
            ..
        } => old_collapsed == new_collapsed,
        Op::SetTrackArmed {
            old_armed,
            new_armed,
            ..
        } => old_armed == new_armed,
        Op::SetTrackFrozen {
            old_frozen,
            new_frozen,
            ..
        } => old_frozen == new_frozen,
        Op::SetTrackDelay {
            old_delay_samples,
            new_delay_samples,
            ..
        } => old_delay_samples == new_delay_samples,
        Op::SetTrackPolarity {
            old_invert,
            new_invert,
            ..
        } => old_invert == new_invert,
        Op::SetTrackTune {
            old_tune_cents,
            new_tune_cents,
            ..
        } => old_tune_cents == new_tune_cents,
        Op::SetTrackMidiProgram {
            old_program,
            new_program,
            ..
        } => old_program == new_program,
        Op::SetTrackSampler {
            old_sampler,
            new_sampler,
            ..
        } => old_sampler == new_sampler,
        Op::SetTrackInputRouting {
            old_input_channels,
            new_input_channels,
            ..
        } => old_input_channels == new_input_channels,
        Op::SetClipPlacementDuration {
            old_duration_ticks,
            new_duration_ticks,
            ..
        } => old_duration_ticks == new_duration_ticks,
        Op::SetClipPlacementMuted {
            old_muted,
            new_muted,
            ..
        } => old_muted == new_muted,
        Op::SetClipPlacementSolo {
            old_solo, new_solo, ..
        } => old_solo == new_solo,
        Op::SetClipPlacementOffset {
            old_offset_samples,
            new_offset_samples,
            ..
        } => old_offset_samples == new_offset_samples,
        Op::SetClipPlacementSourceStart {
            old_source_start_samples,
            new_source_start_samples,
            ..
        } => old_source_start_samples == new_source_start_samples,
        Op::SetClipPlacementLoop {
            old_loop_config,
            new_loop_config,
            ..
        } => old_loop_config == new_loop_config,
        Op::SetClipPlacementFade {
            old_fade_in_ticks,
            old_fade_out_ticks,
            new_fade_in_ticks,
            new_fade_out_ticks,
            ..
        } => old_fade_in_ticks == new_fade_in_ticks && old_fade_out_ticks == new_fade_out_ticks,
        Op::SetDeviceName {
            old_name, new_name, ..
        } => old_name == new_name,
        Op::SetDeviceIrAsset {
            old_ir_asset,
            new_ir_asset,
            ..
        } => old_ir_asset == new_ir_asset,
        Op::SetPluginBinding {
            old_binding,
            new_binding,
            ..
        } => old_binding == new_binding,
        Op::SetAudioConfig {
            old_config,
            new_config,
            ..
        } => old_config == new_config,
        Op::SetRngSeed {
            old_seed, new_seed, ..
        } => old_seed == new_seed,
        Op::SetAuthor {
            old_author,
            new_author,
            ..
        } => old_author == new_author,
        Op::SetTitle {
            old_title,
            new_title,
            ..
        } => old_title == new_title,
        Op::SetDescription {
            old_description,
            new_description,
            ..
        } => old_description == new_description,
        Op::SetTags {
            old_tags, new_tags, ..
        } => old_tags == new_tags,
        Op::SetMacro {
            old_val, new_val, ..
        } => old_val == new_val,
        // ISS-MY62W77P-1FB0F4 & ISS-MY6KXBXV-106B63: skip same-value timing & section updates
        // so they do not push redundant undo history entries.
        Op::SetNoteTiming {
            old_start_tick,
            old_duration_ticks,
            new_start_tick,
            new_duration_ticks,
            ..
        } => old_start_tick == new_start_tick && old_duration_ticks == new_duration_ticks,
        Op::SetSection {
            old_section,
            new_section,
            ..
        } => old_section.as_ref() == Some(new_section),
        // ISS-MY59QE8S-4338E1: skip same-value scene updates so they do not push dead undo steps.
        Op::SetScene {
            old_scene,
            new_scene,
            ..
        } => old_scene.as_ref() == Some(new_scene),
        // ISS-MY687K7E-FA9D1B: skip same-value pitch-shape updates.
        Op::SetNotePitchShape {
            old_bend,
            old_slide,
            new_bend,
            new_slide,
            ..
        } => old_bend == new_bend && old_slide == new_slide,
        _ => false,
    }
}

/// 过滤 `Op::Batch` 里的同值子 op；单 op 同值直接返回 `None`。
/// 返回值计数为“被整体跳过的编译项数”（一个 batch 至多计 1）。
fn filter_same_value_ops(op: Op, no_op_count: &mut usize) -> Option<Op> {
    if let Op::Batch { ops, description } = op {
        let before = ops.len();
        let mut kept: Vec<Op> = ops
            .into_iter()
            .filter(|child| !op_is_same_value(child))
            .collect();
        if kept.len() == before {
            return Some(Op::Batch {
                ops: kept,
                description,
            });
        }
        return match kept.len() {
            0 => {
                // 整批子 op 全同值 ⇒ 这一条用户操作完全 no-op；部分同值只是内部
                // 分解出的子 op 无需写入，不计入 noOpCount（操作本身已生效）。
                *no_op_count = no_op_count.saturating_add(1);
                None
            }
            1 => kept.pop(),
            _ => Some(Op::Batch {
                ops: kept,
                description,
            }),
        };
    }
    if op_is_same_value(&op) {
        *no_op_count = no_op_count.saturating_add(1);
        return None;
    }
    Some(op)
}

/// One pending compile stack entry: submitted op index, op, clip
/// override, batch note index, and error-attribution origin.
type CompileStackItem = (
    usize,
    NoteOp,
    Option<EntityId>,
    Option<usize>,
    Option<OpOrigin>,
);

/// Per-batch compile bookkeeping: the op currently being compiled (for
/// `opIndex` attribution) and collected `setParam` / `setClipPlacementFade` failures.
#[derive(Default)]
struct CompileTracking {
    current_op_index: usize,
    current_origin: Option<OpOrigin>,
    origins: Vec<OpOrigin>,
    collected_failures: Vec<(usize, Fault)>,
    no_op_count: usize,
    /// Submitted `ops[]` indices of ops dropped as same-value no-ops
    /// (T-FIX-2021190: the proposal title counts effective ops only and
    /// the `noOp` warning names the dropped submitted indices, so the
    /// title / `opCount` / warning disclosures correlate).
    no_op_op_indices: Vec<usize>,
}

/// `compile` 的实现本体（错误表见此）。
#[allow(clippy::too_many_arguments)]
fn compile_inner(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    origins: &[OpOrigin],
    param_echoes: Option<&mut Vec<ParamEcho>>,
    is_deleted_in_history: impl FnMut(&EntityId, &EntityId) -> bool,
    locale: Locale,
) -> Result<CompiledOps, Fault> {
    // T-FIX-2020349: `setParam` failures are collected across the whole
    // batch instead of aborting at the first bad op, so one round trip
    // reports every bad op (atomically rejected either way).
    // `setClipPlacementFade` failures collect the same way
    // (ISS-MYA8IRL7-C31220): otherwise a MIDI placement listed before a
    // bogus placement id masks the nonexistent member entirely.
    let mut tracking = CompileTracking {
        origins: origins.to_vec(),
        ..CompileTracking::default()
    };
    let result = compile_inner_tracked(
        project,
        track_id,
        clip_id,
        ops,
        param_echoes,
        is_deleted_in_history,
        &mut tracking,
        locale,
    );
    if tracking.collected_failures.is_empty() {
        result.map_err(|fault| match &tracking.current_origin {
            Some(origin) => attribute_fault(fault, origin),
            None => attach_op_index(fault, tracking.current_op_index),
        })
    } else {
        // A collected failure precedes any later hard error in
        // batch order, so the aggregate is the reported failure.
        let mut failures = tracking.collected_failures;
        annotate_collected_batch_failures(&mut failures);
        Err(batch_failures_fault(failures))
    }
}

/// Give compile-collected batch failures the same affected-id disclosure
/// parse failures get from [`CollectedParseFailure::finish`]: every entry
/// from one submitted batch op names the batch field, how many members
/// failed with that cause, and a bounded sample of their ids, so a
/// partially out-of-range `placementIds` fade locates its bad members
/// without a full project query (ISS-MYB16Y77-D712F9).
fn annotate_collected_batch_failures(failures: &mut [(usize, Fault)]) {
    fn batch_key(index: usize, fault: &Fault) -> Option<((usize, String, String), String)> {
        let Fault::Domain {
            data: Some(Value::Object(data)),
            ..
        } = fault
        else {
            return None;
        };
        let batch_field = data.get("batchField")?.as_str()?;
        let id = data
            .get("placementId")
            .or_else(|| data.get("batchId"))?
            .as_str()?;
        let reason = data
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Some((
            (index, batch_field.to_owned(), reason.to_owned()),
            id.to_owned(),
        ))
    }
    let mut groups: BTreeMap<(usize, String, String), Vec<String>> = BTreeMap::new();
    for (index, fault) in failures.iter() {
        if let Some((key, id)) = batch_key(*index, fault) {
            groups.entry(key).or_default().push(id);
        }
    }
    for (index, fault) in failures.iter_mut() {
        let Some((key, _)) = batch_key(*index, fault) else {
            continue;
        };
        let Some(ids) = groups.get(&key) else {
            continue;
        };
        let sample: Vec<String> = ids.iter().take(MAX_AFFECTED_ID_SAMPLE).cloned().collect();
        let omitted = ids.len() - sample.len();
        if let Some(data) = fault_data_mut(fault) {
            data.insert("affectedIdCount".to_owned(), Value::from(ids.len()));
            data.insert("affectedIdsSample".to_owned(), Value::from(sample));
            data.insert("affectedIdsTruncated".to_owned(), Value::from(omitted > 0));
            data.insert("omittedAffectedIdCount".to_owned(), Value::from(omitted));
        }
    }
}

/// Collapse collected batch failures: a single failure keeps its original
/// fault shape (`reason`/`opIndex`/`detail` unchanged); several failures
/// aggregate via [`ops_validation_failed`].
fn batch_failures_fault(mut failures: Vec<(usize, Fault)>) -> Fault {
    if failures.len() == 1 {
        let (index, fault) = failures.pop().expect("刚检查过长度");
        attach_op_index(fault, index)
    } else {
        ops_validation_failed(failures)
    }
}

/// 波纹平移一个 tick：结果必须落在模型时间轴 `0..=MAX_TIMELINE_TICK` 内。
/// `insertTime` 与 `deleteRange` 共用（后者 delta 为负、at_tick 为区间起点）。
fn ripple_shift_tick(
    op_name: &str,
    tick: u64,
    delta: i64,
    field: &str,
    at_tick: u64,
) -> Result<u64, Fault> {
    let shifted = i128::from(tick) + i128::from(delta);
    let max = i128::from(yeban_model::project::MAX_TIMELINE_TICK);
    if shifted < 0 || shifted > max {
        return Err(fault_json!(out_of_range, format!(
                "`{op_name}` 平移越界：{field} {tick} + ({delta}) = {shifted}，允许范围 0..={max}（atTick={at_tick}）；整批已原子拒绝，未改任何状态"
            ), "reason": "rippleTickOutOfRange",
            "field": field,
            "tick": tick,
            "deltaTicks": delta,
            "atTick": at_tick,
            "min": 0,
            "max": yeban_model::project::MAX_TIMELINE_TICK,));
    }
    Ok(u64::try_from(shifted).expect("checked 0..=MAX_TIMELINE_TICK"))
}

#[derive(Clone, Copy)]
struct RippleSpan {
    id: EntityId,
    start: u64,
    end: u64,
    changed: bool,
}

/// 终态重叠扫描（O(n log n)）：只报告至少一方被本次波纹改动的重叠对；
/// 排序扫描维护"最大终点"即可判定当前区间是否与任一前序区间相交。
fn first_changed_overlap(spans: &[RippleSpan]) -> Option<(RippleSpan, RippleSpan)> {
    let mut sorted = spans.to_vec();
    sorted.sort_unstable_by_key(|span| (span.start, span.end, span.id));
    let mut max_all: Option<RippleSpan> = None;
    let mut max_changed: Option<RippleSpan> = None;
    for span in sorted {
        if span.changed {
            if let Some(previous) = max_all.filter(|previous| previous.end > span.start) {
                return Some((previous, span));
            }
        } else if let Some(previous) = max_changed.filter(|previous| previous.end > span.start) {
            return Some((previous, span));
        }
        if max_all.is_none_or(|previous| span.end > previous.end) {
            max_all = Some(span);
        }
        if span.changed && max_changed.is_none_or(|previous| span.end > previous.end) {
            max_changed = Some(span);
        }
    }
    None
}

/// 把一次 `insertTime` 编译为多条现有模型 op（placements + sections + automation）。
/// 所有校验先算终态，任何越界/重叠/折叠整批响亮拒绝，绝不留下半截改动。
fn compile_insert_time_ops(
    project: &YebanProjectV1,
    at_tick: u64,
    delta_ticks: i64,
) -> Result<Vec<Op>, Fault> {
    let max_tick = yeban_model::project::MAX_TIMELINE_TICK;
    if at_tick > max_tick {
        return Err(fault_json!(out_of_range, format!(
                "`insertTime.atTick` 越界：{at_tick} 超过时间轴上限 {max_tick}"
            ), "reason": "rippleTickOutOfRange",
            "field": "atTick",
            "value": at_tick,
            "max": max_tick,));
    }
    if delta_ticks == 0 {
        return Err(fault_json!(invalid_param,
            "`insertTime.deltaTicks` 不能为 0：拒绝静默空操作",
            "reason": "rippleDeltaZero"));
    }

    let mut ops = Vec::new();

    // 1) placements：同一轨上 start_tick >= at_tick 的摆放整体平移；
    //    终态若与未移动摆放产生新重叠，整批响亮拒绝。
    for (track_id, track) in &project.tracks {
        struct PlacementSpan {
            id: EntityId,
            start: u64,
            end: u64,
            changed: bool,
            op: Option<Op>,
        }
        let mut spans = Vec::with_capacity(track.clips.len());
        for placement in track.clips.values() {
            let old_end = placement
                .start_tick
                .checked_add(placement.duration_ticks)
                .ok_or_else(|| {
                    fault_json!(out_of_range,
                    format!("摆放 {} 的终点溢出", placement.id),
                    "reason": "rippleTickOutOfRange",
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement.id.to_canonical_string())
                })?;
            if placement.start_tick >= at_tick {
                let new_start = ripple_shift_tick(
                    INSERT_TIME_KIND,
                    placement.start_tick,
                    delta_ticks,
                    "placement.startTick",
                    at_tick,
                )?;
                let new_end = ripple_shift_tick(
                    INSERT_TIME_KIND,
                    old_end,
                    delta_ticks,
                    "placement.endTick",
                    at_tick,
                )?;
                spans.push(PlacementSpan {
                    id: placement.id,
                    start: new_start,
                    end: new_end,
                    changed: true,
                    op: Some(Op::MoveClipPlacement {
                        track_id: *track_id,
                        placement_id: placement.id,
                        old_start_tick: placement.start_tick,
                        new_start_tick: new_start,
                    }),
                });
            } else {
                spans.push(PlacementSpan {
                    id: placement.id,
                    start: placement.start_tick,
                    end: old_end,
                    changed: false,
                    op: None,
                });
            }
        }
        if let Some((a, b)) = first_changed_overlap(
            &spans
                .iter()
                .map(|span| RippleSpan {
                    id: span.id,
                    start: span.start,
                    end: span.end,
                    changed: span.changed,
                })
                .collect::<Vec<_>>(),
        ) {
            return Err(fault_json!(invalid_param, format!(
                    "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 后会让音轨 {track_id} 的摆放 {} [{}, {}) 与 {} [{}, {}) 重叠；整批已原子拒绝，未改任何状态"
                    , a.id, a.start, a.end, b.id, b.start, b.end
                ), "reason": "ripplePlacementOverlap",
                "trackId": track_id.to_canonical_string(),
                "placementId": a.id.to_canonical_string(),
                "otherPlacementId": b.id.to_canonical_string(),
                "firstRange": {"startTick": a.start, "endTick": a.end},
                "secondRange": {"startTick": b.start, "endTick": b.end},
                "atTick": at_tick,
                "deltaTicks": delta_ticks,
                "stateChanged": false,));
        }
        ops.extend(spans.into_iter().filter_map(|span| span.op));
    }

    // 2) sections：start >= at_tick 的段落整体平移；跨 at_tick 的段落只把
    //    end_tick 加 delta（正延长 / 负缩短，并在 warnings 报告）；终态越界、
    //    时值归零或与其它段交叉重叠时响亮拒绝。
    struct SectionUpdate {
        old: SectionV3,
        final_start: u64,
        final_end: u64,
        changed: bool,
    }
    let mut updates = Vec::with_capacity(project.sections.len());
    for section in project.sections.values() {
        let mut new_section = section.clone();
        let mut changed = false;
        if section.start_tick >= at_tick {
            new_section.start_tick = ripple_shift_tick(
                INSERT_TIME_KIND,
                section.start_tick,
                delta_ticks,
                "section.startTick",
                at_tick,
            )?;
            new_section.end_tick = ripple_shift_tick(
                INSERT_TIME_KIND,
                section.end_tick,
                delta_ticks,
                "section.endTick",
                at_tick,
            )?;
            changed = true;
        } else if section.start_tick < at_tick && at_tick < section.end_tick {
            new_section.end_tick = ripple_shift_tick(
                INSERT_TIME_KIND,
                section.end_tick,
                delta_ticks,
                "section.endTick",
                at_tick,
            )?;
            if new_section.end_tick <= new_section.start_tick {
                return Err(fault_json!(invalid_param, format!(
                        "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 会让跨界段落 {} [{}, {}) 时值归零或倒置（新终点 {}）；整批已原子拒绝，未改任何状态"
                        , section.id, section.start_tick, section.end_tick, new_section.end_tick
                    ), "reason": "rippleSectionRangeInvalid",
                    "sectionId": section.id.to_canonical_string(),
                    "oldStartTick": section.start_tick,
                    "oldEndTick": section.end_tick,
                    "newEndTick": new_section.end_tick,
                    "atTick": at_tick,
                    "deltaTicks": delta_ticks,
                    "stateChanged": false,));
            }
            changed = true;
        }
        if new_section.end_tick <= new_section.start_tick {
            return Err(fault_json!(invalid_param, format!(
                    "`insertTime` 平移后段落 {} 区间非法: [{}, {})；整批已原子拒绝，未改任何状态"
                    , section.id, new_section.start_tick, new_section.end_tick
                ), "reason": "rippleSectionRangeInvalid",
                "sectionId": section.id.to_canonical_string(),
                "atTick": at_tick,
                "deltaTicks": delta_ticks,
                "stateChanged": false,));
        }
        updates.push(SectionUpdate {
            final_start: new_section.start_tick,
            final_end: new_section.end_tick,
            old: section.clone(),
            changed,
        });
    }
    if let Some((a, b)) = first_changed_overlap(
        &updates
            .iter()
            .map(|update| RippleSpan {
                id: update.old.id,
                start: update.final_start,
                end: update.final_end,
                changed: update.changed,
            })
            .collect::<Vec<_>>(),
    ) {
        return Err(fault_json!(invalid_param, format!(
                "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 后段落 {} [{}, {}) 与 {} [{}, {}) 重叠；整批已原子拒绝，未改任何状态"
                , a.id, a.start, a.end, b.id, b.start, b.end
            ), "reason": "rippleSectionOverlap",
            "sectionId": a.id.to_canonical_string(),
            "otherSectionId": b.id.to_canonical_string(),
            "firstRange": {"startTick": a.start, "endTick": a.end},
            "secondRange": {"startTick": b.start, "endTick": b.end},
            "atTick": at_tick,
            "deltaTicks": delta_ticks,
            "stateChanged": false,));
    }
    let mut changed_sections: Vec<SectionUpdate> = updates
        .into_iter()
        .filter(|update| update.changed)
        .collect();
    if delta_ticks > 0 {
        // 正向插入：高 tick 段落先右移，避免中间态与尚未移动的后续段落重叠。
        changed_sections.sort_by_key(|a| std::cmp::Reverse((a.old.start_tick, a.old.id)));
    } else {
        // 负向移除：低 tick 段落先左移，避免中间态与尚未移动的前序段落重叠。
        changed_sections.sort_by_key(|a| (a.old.start_tick, a.old.id));
    }
    for update in changed_sections {
        ops.push(shifted_section_op(
            &update.old,
            update.final_start,
            update.final_end,
        ));
    }

    // 3) automation：每条轨每条泳道内 tick >= at_tick 的点整体平移；
    //    负向移除若与未移动点撞到同一 tick，整批响亮拒绝。
    for (track_id, track) in &project.tracks {
        for (target, lane) in &track.automation_lanes {
            let mut final_ticks: BTreeMap<u64, EntityId> = BTreeMap::new();
            let mut moved: Vec<(AutomationPoint, AutomationPoint)> = Vec::new();
            for point in lane.points.values() {
                let new_tick = if point.tick >= at_tick {
                    ripple_shift_tick(
                        INSERT_TIME_KIND,
                        point.tick,
                        delta_ticks,
                        "automation.tick",
                        at_tick,
                    )?
                } else {
                    point.tick
                };
                if let Some(existing) = final_ticks.insert(new_tick, point.id)
                    && existing != point.id
                {
                    return Err(fault_json!(invalid_param, format!(
                            "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 后自动化点 {} 与 {} 在音轨 {track_id} 的同一泳道撞到 tick {new_tick}；整批已原子拒绝，未改任何状态"
                            , point.id, existing
                        ), "reason": "rippleAutomationTickConflict",
                        "trackId": track_id.to_canonical_string(),
                        "target": format!("{target:?}"),
                        "pointId": point.id.to_canonical_string(),
                        "otherPointId": existing.to_canonical_string(),
                        "tick": new_tick,
                        "atTick": at_tick,
                        "deltaTicks": delta_ticks,
                        "stateChanged": false,));
                }
                if point.tick >= at_tick {
                    let mut new_point = *point;
                    new_point.tick = new_tick;
                    moved.push((*point, new_point));
                }
            }
            for (old_point, new_point) in moved {
                ops.push(Op::SetAutomationPoint {
                    target: *target,
                    point_id: old_point.id,
                    old_point: Some(old_point),
                    new_point,
                });
            }
        }
    }

    // 4) tempo_map / time_signature_map：tick >= at_tick 的映射点随内容整体平移。
    //    不移动会让速度/拍号变化点与移位后的片段、小节错位。
    let mut tempo_moves: Vec<(u64, u64, f64)> = Vec::new();
    for (&tick, &bpm) in &project.tempo_map {
        if tick < at_tick {
            continue;
        }
        let new_tick = ripple_shift_tick(
            INSERT_TIME_KIND,
            tick,
            delta_ticks,
            "tempo_map.tick",
            at_tick,
        )?;
        if new_tick == 0 {
            return Err(fault_json!(out_of_range, format!(
                    "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 会让速度映射点 {tick} 落到 tick 0（映射点不允许 tick 0）；整批已原子拒绝，未改任何状态"
                ), "reason": "rippleMapPointZeroTick",
                "field": "tempo_map.tick",
                "tick": tick,
                "atTick": at_tick,
                "deltaTicks": delta_ticks,
                "stateChanged": false));
        }
        if new_tick < at_tick && project.tempo_map.contains_key(&new_tick) {
            return Err(fault_json!(invalid_param, format!(
                    "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 会让速度映射点 {tick} 与未平移的速度映射点 {new_tick} 撞到同一 tick；整批已原子拒绝，未改任何状态"
                ), "reason": "rippleTempoMapTickConflict",
                "field": "tempo_map.tick",
                "tick": tick,
                "conflictingTick": new_tick,
                "atTick": at_tick,
                "deltaTicks": delta_ticks,
                "stateChanged": false));
        }
        tempo_moves.push((tick, new_tick, bpm));
    }
    if delta_ticks > 0 {
        tempo_moves.sort_by_key(|(old_tick, _, _)| std::cmp::Reverse(*old_tick));
    } else {
        tempo_moves.sort_by_key(|(old_tick, _, _)| *old_tick);
    }
    for (old_tick, new_tick, bpm) in tempo_moves {
        ops.push(Op::SetTempoPoint {
            tick: old_tick,
            old_bpm: Some(bpm),
            new_bpm: None,
        });
        ops.push(Op::SetTempoPoint {
            tick: new_tick,
            old_bpm: None,
            new_bpm: Some(bpm),
        });
    }

    let mut time_signature_moves: Vec<(u64, u64, yeban_model::TimeSignature)> = Vec::new();
    for (&tick, &time_signature) in &project.time_signature_map {
        if tick < at_tick {
            continue;
        }
        let new_tick = ripple_shift_tick(
            INSERT_TIME_KIND,
            tick,
            delta_ticks,
            "time_signature_map.tick",
            at_tick,
        )?;
        if new_tick == 0 {
            return Err(fault_json!(out_of_range, format!(
                    "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 会让拍号映射点 {tick} 落到 tick 0（映射点不允许 tick 0）；整批已原子拒绝，未改任何状态"
                ), "reason": "rippleMapPointZeroTick",
                "field": "time_signature_map.tick",
                "tick": tick,
                "atTick": at_tick,
                "deltaTicks": delta_ticks,
                "stateChanged": false));
        }
        if new_tick < at_tick && project.time_signature_map.contains_key(&new_tick) {
            return Err(fault_json!(invalid_param, format!(
                    "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 会让拍号映射点 {tick} 与未平移的拍号映射点 {new_tick} 撞到同一 tick；整批已原子拒绝，未改任何状态"
                ), "reason": "rippleTimeSignatureMapTickConflict",
                "field": "time_signature_map.tick",
                "tick": tick,
                "conflictingTick": new_tick,
                "atTick": at_tick,
                "deltaTicks": delta_ticks,
                "stateChanged": false));
        }
        time_signature_moves.push((tick, new_tick, time_signature));
    }
    if delta_ticks > 0 {
        time_signature_moves.sort_by_key(|(old_tick, _, _)| std::cmp::Reverse(*old_tick));
    } else {
        time_signature_moves.sort_by_key(|(old_tick, _, _)| *old_tick);
    }
    for (old_tick, new_tick, time_signature) in time_signature_moves {
        ops.push(Op::SetTimeSignaturePoint {
            tick: old_tick,
            old_time_signature: Some(time_signature),
            new_time_signature: None,
        });
        ops.push(Op::SetTimeSignaturePoint {
            tick: new_tick,
            old_time_signature: None,
            new_time_signature: Some(time_signature),
        });
    }

    // 5) lyrics / markers / chords：同样锚定时间轴的工程级实体随内容整体平移。
    //    只移 placements/sections/automation/映射点会让歌词、标记、和弦标注
    //    静默停在原 tick，与移位后的音乐错位（ISS-MYCDRL55-7F1B9B）。
    if project.lyrics.iter().any(|line| line.start_tick >= at_tick) {
        let mut new_lines = Vec::with_capacity(project.lyrics.len());
        for line in &project.lyrics {
            let mut new_line = line.clone();
            if line.start_tick >= at_tick {
                new_line.start_tick = ripple_shift_tick(
                    INSERT_TIME_KIND,
                    line.start_tick,
                    delta_ticks,
                    "lyrics.startTick",
                    at_tick,
                )?;
            }
            new_lines.push(new_line);
        }
        // 歌词要求 start_tick 严格升序：负向平移撞上未平移行时整批响亮拒绝，
        // 不静默合并/丢行。
        for pair in new_lines.windows(2) {
            if pair[1].start_tick <= pair[0].start_tick {
                return Err(fault_json!(invalid_param, format!(
                        "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 会让歌词行 {} 与 {} 的起始 tick 不再严格升序（{} 后接 {}）；整批已原子拒绝，未改任何状态",
                        pair[0].text, pair[1].text, pair[0].start_tick, pair[1].start_tick
                    ), "reason": "rippleLyricsTickConflict",
                    "field": "lyrics.startTick",
                    "tick": pair[1].start_tick,
                    "conflictingTick": pair[0].start_tick,
                    "atTick": at_tick,
                    "deltaTicks": delta_ticks,
                    "stateChanged": false));
            }
        }
        ops.push(Op::SetLyrics {
            old_lines: project.lyrics.clone(),
            new_lines,
            lrc_text: None,
        });
    }

    let mut marker_moves: Vec<(yeban_model::PlaybackMarker, yeban_model::PlaybackMarker)> =
        Vec::new();
    for marker in &project.markers {
        if marker.tick < at_tick {
            continue;
        }
        let new_tick = ripple_shift_tick(
            INSERT_TIME_KIND,
            marker.tick,
            delta_ticks,
            "markers.tick",
            at_tick,
        )?;
        if new_tick < at_tick
            && project
                .markers
                .iter()
                .any(|other| other.tick == new_tick && other.id != marker.id)
        {
            return Err(fault_json!(invalid_param, format!(
                    "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 会让标记 {} 与未平移的标记撞到同一 tick {new_tick}；整批已原子拒绝，未改任何状态",
                    marker.id
                ), "reason": "rippleMarkerTickConflict",
                "field": "markers.tick",
                "markerId": marker.id.to_canonical_string(),
                "tick": marker.tick,
                "conflictingTick": new_tick,
                "atTick": at_tick,
                "deltaTicks": delta_ticks,
                "stateChanged": false));
        }
        let mut new_marker = marker.clone();
        new_marker.tick = new_tick;
        marker_moves.push((marker.clone(), new_marker));
    }
    if delta_ticks > 0 {
        marker_moves.sort_by_key(|(old, _)| std::cmp::Reverse(old.tick));
    } else {
        marker_moves.sort_by_key(|(old, _)| old.tick);
    }
    for (old_marker, new_marker) in marker_moves {
        ops.push(Op::DeletePlaybackMarker { marker: old_marker });
        ops.push(Op::AddPlaybackMarker { marker: new_marker });
    }

    if project.chords.iter().any(|chord| {
        chord.tick >= at_tick
            || (chord.tick < at_tick && at_tick < chord.tick.saturating_add(chord.duration_ticks))
    }) {
        let mut new_chords = Vec::with_capacity(project.chords.len());
        for chord in &project.chords {
            let mut new_chord = chord.clone();
            if chord.tick >= at_tick {
                new_chord.tick = ripple_shift_tick(
                    INSERT_TIME_KIND,
                    chord.tick,
                    delta_ticks,
                    "chords.tick",
                    at_tick,
                )?;
            } else if at_tick < chord.tick.saturating_add(chord.duration_ticks) {
                // 跨 at_tick 的和弦标注与跨界段落同口径：起点不动、尾部同步
                // 延长/缩短；时值归零或倒置时响亮拒绝。
                let old_end = chord.tick.saturating_add(chord.duration_ticks);
                let new_end = ripple_shift_tick(
                    INSERT_TIME_KIND,
                    old_end,
                    delta_ticks,
                    "chords.endTick",
                    at_tick,
                )?;
                if new_end <= chord.tick {
                    return Err(fault_json!(invalid_param, format!(
                            "`insertTime` 在 tick {at_tick} 平移 {delta_ticks} 会让跨界和弦标注 {} [{}, {}) 时值归零或倒置（新终点 {new_end}）；整批已原子拒绝，未改任何状态",
                            chord.symbol, chord.tick, old_end
                        ), "reason": "rippleChordRangeInvalid",
                        "chordId": chord.id.to_canonical_string(),
                        "oldStartTick": chord.tick,
                        "oldEndTick": old_end,
                        "newEndTick": new_end,
                        "atTick": at_tick,
                        "deltaTicks": delta_ticks,
                        "stateChanged": false));
                }
                new_chord.duration_ticks = new_end - chord.tick;
            }
            new_chords.push(new_chord);
        }
        new_chords.sort_by_key(|chord| (chord.tick, chord.id));
        ops.push(Op::SetChords {
            old_chords: project.chords.clone(),
            new_chords,
        });
    }

    Ok(ops)
}

/// 披露**合法但永不被采样**的弯音点 / 滑音段（`ISS-MY84R2CX-E201FB` /
/// `ISS-MXSN2N7R-084670` / `ISS-MXSY3IGQ-92B828`，同类一并覆盖）：
/// ADR-0012 D6 刻意允许 `tick > duration_ticks` 的点（`SetNoteTiming` 可缩短
/// 时值，模型不能拒绝），但这些点落在鸣响区间之外、永不参与求值；滑音
/// `duration_ticks` 超过音符时值同样在音符结束后无效。这里在写入面统一
/// 披露（add / addChord / addNotes / setNotePitchShape / setPitchBendPoint），
/// 不改变 D6 的允许语义，只让「静默写了一条听不到的尾巴」变成可见警告。
pub fn pitch_shape_beyond_duration_warnings(
    project: &YebanProjectV1,
    clip_id: &EntityId,
    ops: &[NoteOp],
) -> Vec<Value> {
    const MAX_INDIVIDUAL_WARNINGS: usize = 8;
    let mut findings: Vec<Value> = Vec::new();
    let mut total = 0usize;

    let mut note_finding = |op_index: usize,
                            note_id: &EntityId,
                            duration_ticks: u64,
                            curve: &[(u64, i16)],
                            slide: Option<&SlideConfig>| {
        let max_bend_tick = curve
            .iter()
            .map(|(tick, _)| *tick)
            .filter(|tick| *tick > duration_ticks)
            .max();
        let slide_duration_ticks = slide
            .map(|slide| slide.duration_ticks)
            .filter(|duration| *duration > duration_ticks);
        if max_bend_tick.is_none() && slide_duration_ticks.is_none() {
            return;
        }
        total = total.saturating_add(1);
        if findings.len() >= MAX_INDIVIDUAL_WARNINGS {
            return;
        }
        let mut warning = serde_json::json!({
            "code": "pitchShapeBeyondNoteDuration",
            "severity": "warning",
            "blocking": false,
            "opIndex": op_index,
            "noteId": note_id.to_canonical_string(),
            "durationTicks": duration_ticks,
            "message": "pitch-bend point or slide extends beyond note duration (ADR-0012 D6: legal but never sampled); rendering ignores it",
            "hint": "缩短弯音点 tick / 滑音 durationTicks 到音符时值以内，或缩短时值后同步清理曲线；超出部分永不采样",
        });
        if let (Some(tick), Some(object)) = (max_bend_tick, warning.as_object_mut()) {
            object.insert("maxPitchBendTick".to_owned(), Value::from(tick));
        }
        if let (Some(duration), Some(object)) = (slide_duration_ticks, warning.as_object_mut()) {
            object.insert("slideDurationTicks".to_owned(), Value::from(duration));
        }
        findings.push(warning);
    };

    for (op_index, op) in ops.iter().enumerate() {
        match op {
            NoteOp::Add { note } => note_finding(
                op_index,
                &note.id,
                note.duration_ticks,
                &note.pitch_bend_curve,
                note.slide.as_ref(),
            ),
            NoteOp::AddChord { notes } | NoteOp::AddNotes { notes } => {
                for note in notes {
                    note_finding(
                        op_index,
                        &note.id,
                        note.duration_ticks,
                        &note.pitch_bend_curve,
                        note.slide.as_ref(),
                    );
                }
            }
            NoteOp::SetNotePitchShape {
                note_id,
                new_bend,
                new_slide,
            } => {
                if let Ok(note) = project.note(clip_id, note_id) {
                    note_finding(
                        op_index,
                        note_id,
                        note.duration_ticks,
                        new_bend,
                        new_slide.as_ref(),
                    );
                }
            }
            NoteOp::SetNotePitchBendPoint {
                note_id,
                tick,
                cents: Some(_),
            } => {
                if let Ok(note) = project.note(clip_id, note_id) {
                    let point = [(*tick, 0_i16)];
                    note_finding(op_index, note_id, note.duration_ticks, &point, None);
                }
            }
            _ => {}
        }
    }
    if total > findings.len() {
        findings.push(serde_json::json!({
            "code": "pitchShapeBeyondNoteDuration",
            "severity": "warning",
            "blocking": false,
            "omittedCount": total - findings.len(),
            "message": "additional notes have pitch-bend points or slides beyond their note duration; individual warnings are bounded",
        }));
    }
    findings
}

/// Every note a `quantizeClip` op in this batch scopes over, as
/// `(clip_id, note_id)` keys (T-FIX-2021231, ISS-MYCB2K7V-13AF1F).
/// Quantize expands to compiled ops only for notes that move or are
/// dropped as collisions, so the receipt summary must be seeded with
/// this set or on-grid notes vanish from `unchangedNoteCount` and
/// `changed + unchanged` never adds up to the scoped total. Seeding
/// the summary (instead of emitting same-value ops) keeps the
/// proposal/history surface free of no-change writes.
pub(crate) fn quantize_scoped_note_keys(
    project: &YebanProjectV1,
    clip_id: &EntityId,
    ops: &[NoteOp],
) -> BTreeSet<(EntityId, EntityId)> {
    let mut keys = BTreeSet::new();
    let Some(notes) = project
        .clip_pool
        .get(clip_id)
        .and_then(|entry| entry.content.notes())
    else {
        return keys;
    };
    for op in ops {
        let NoteOp::QuantizeClip { selection, .. } = op else {
            continue;
        };
        for note_id in filtered_clip_notes(notes, selection).keys() {
            keys.insert((*clip_id, *note_id));
        }
    }
    keys
}

/// Discloses same-pitch notes dropped by deterministic deduplication during
/// `quantizeClip` (`ISS-MY1X0361-718F41`).
pub(crate) fn quantize_collision_warnings(
    project: &YebanProjectV1,
    clip_id: &EntityId,
    ops: &[NoteOp],
) -> Vec<Value> {
    let Some(notes) = project
        .clip_pool
        .get(clip_id)
        .and_then(|entry| entry.content.notes())
    else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    for op in ops {
        let NoteOp::QuantizeClip {
            grid_ticks,
            strength_permille,
            swing_permille,
            selection,
        } = op
        else {
            continue;
        };
        let scoped = filtered_clip_notes(notes, selection);
        let mut seen: BTreeSet<(u8, u64)> = BTreeSet::new();
        let mut dropped = 0usize;
        let mut kept = 0usize;
        for note in scoped.values() {
            let snapped = quantize_tick_with_swing(
                note.start_tick,
                *grid_ticks,
                *strength_permille,
                *swing_permille,
            );
            if seen.insert((note.pitch, snapped)) {
                kept += 1;
            } else {
                dropped += 1;
            }
        }
        if dropped > 0 {
            warnings.push(serde_json::json!({
                "code": "quantizeCollisionDropped",
                "clipId": clip_id.to_canonical_string(),
                "droppedCount": dropped,
                "keptCount": kept,
                "message": "quantizeClip merged colliding same-pitch notes at identical snapped ticks and dropped duplicate notes",
            }));
        }
    }
    warnings
}

/// 预先收集 `insertTime` 的可见警告：跨界段落延长/缩短、跨起点摆放保持不动。
/// 按批内顺序在模拟副本上推进，确保多条纹波 op 的警告与真实终态一致。
pub fn insert_time_warnings(project: &YebanProjectV1, ops: &[NoteOp]) -> Vec<Value> {
    if !ops.iter().any(|op| matches!(op, NoteOp::InsertTime { .. })) {
        return Vec::new();
    }
    let mut simulated = project.clone();
    let mut warnings = Vec::new();
    for op in ops {
        let NoteOp::InsertTime {
            at_tick,
            delta_ticks,
        } = op
        else {
            continue;
        };
        for section in simulated.sections.values() {
            if section.start_tick < *at_tick && *at_tick < section.end_tick {
                let new_end = ripple_shift_tick(
                    INSERT_TIME_KIND,
                    section.end_tick,
                    *delta_ticks,
                    "section.endTick",
                    *at_tick,
                )
                .unwrap_or(section.end_tick);
                let action = if *delta_ticks > 0 { "延长" } else { "缩短" };
                warnings.push(serde_json::json!({
                    "code": "sectionSpanningAtTickExtended",
                    "message": format!(
                        "insertTime 在 tick {at_tick} 插入/移除 {delta_ticks} tick 命中跨界段落 \"{}\" ({})：尾部同步{action} {} → {} tick（后续段落整体平移）；跨越段落的既有区间未被切开",
                        section.name, section.id, section.end_tick, new_end
                    ),
                    "sectionId": section.id.to_canonical_string(),
                    "sectionName": section.name,
                    "atTick": at_tick,
                    "deltaTicks": delta_ticks,
                    "oldStartTick": section.start_tick,
                    "oldEndTick": section.end_tick,
                    "newStartTick": section.start_tick,
                    "newEndTick": new_end,
                }));
            }
        }
        for (track_id, track) in &simulated.tracks {
            for placement in track.clips.values() {
                let end_tick = placement
                    .start_tick
                    .saturating_add(placement.duration_ticks);
                if placement.start_tick < *at_tick && *at_tick < end_tick {
                    warnings.push(serde_json::json!({
                        "code": "placementSpanningAtTickUnchanged",
                        "message": format!(
                            "insertTime 在 tick {at_tick} 插入/移除 {delta_ticks} tick 命中跨界摆放 \"{}\" [{}, {})：摆放不切开、保持原起点原位；其后的摆放整体平移",
                            placement.id, placement.start_tick, end_tick
                        ),
                        "trackId": track_id.to_canonical_string(),
                        "placementId": placement.id.to_canonical_string(),
                        "clipId": placement.clip_id.to_canonical_string(),
                        "atTick": at_tick,
                        "deltaTicks": delta_ticks,
                        "startTick": placement.start_tick,
                        "endTick": end_tick,
                    }));
                }
            }
        }
        if let Ok(compiled_ops) = compile_insert_time_ops(&simulated, *at_tick, *delta_ticks) {
            for compiled_op in compiled_ops {
                if compiled_op.apply(&mut simulated).is_err() {
                    break;
                }
            }
        }
    }
    warnings
}

/// ISS-MYADPHWG-FF89EE: a proper-subset `deleteRange` ripples only the
/// selected tracks; sections stay put. When sections overlap the deleted
/// range (they would have moved under a global ripple), disclose that so
/// callers do not mistake the result for a global timeline ripple.
pub fn delete_range_warnings(project: &YebanProjectV1, ops: &[NoteOp]) -> Vec<Value> {
    let mut warnings = Vec::new();
    for op in ops {
        let NoteOp::DeleteRange {
            start_tick,
            end_tick,
            track_ids,
        } = op
        else {
            continue;
        };
        // T-FIX-2021323 (ISS-MYCDUB7T-6210B6): splitting a placement that
        // carries a placement cue keeps the cue on the left segment only;
        // the new right-segment placement has no cue (cue names/numbers are
        // project-unique, so it cannot be copied verbatim, same rule as
        // duplicateTrack). Disclose it instead of silently producing a
        // cue-less placement that shows up unnamed in the cue sheet.
        let selected: Vec<EntityId> = match track_ids {
            None => project.tracks.keys().copied().collect(),
            Some(ids) => ids.clone(),
        };
        for track_id in &selected {
            let Some(track) = project.tracks.get(track_id) else {
                continue;
            };
            for placement in track.clips.values() {
                let p_start = placement.start_tick;
                let p_end = p_start.saturating_add(placement.duration_ticks);
                if !(p_start < *start_tick && p_end > *end_tick) {
                    continue;
                }
                let Some(cue) = project.placement_cues.get(&placement.id) else {
                    continue;
                };
                // Same deterministic identity compile_delete_range assigns
                // the right segment (salt 0 unless that id already exists).
                let seed = format!(
                    "{}:{}:{}:{}:placement",
                    track_id.to_canonical_string(),
                    placement.id.to_canonical_string(),
                    start_tick,
                    end_tick
                );
                let candidate = deterministic_id(&format!("delete-range:{seed}:0"));
                let mut warning = serde_json::json!({
                    "code": "placementCueNotCopied",
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement.id.to_canonical_string(),
                    "cueNumber": cue.number,
                    "cueName": cue.name,
                    "cueNotes": cue.notes,
                    "cueStandby": cue.standby,
                    "newPlacementStartTick": start_tick,
                    "message": "deleteRange 切分带 placement cue 的摆放：cue 仅保留在左段（原摆放），右段新摆放没有 cue（cue 名称/编号在工程内唯一，不能原样复制）；如需给右段设 cue 请显式 setPlacementCue 并使用未占用的名称/编号",
                });
                if !collect_all_entity_ids(project).contains(&candidate) {
                    warning["newPlacementId"] = Value::from(candidate.to_canonical_string());
                }
                warnings.push(warning);
            }
        }
        let Some(ids) = track_ids else {
            continue;
        };
        if ids.len() >= project.tracks.len() {
            continue;
        }
        let affected: Vec<String> = project
            .sections
            .values()
            .filter(|section| section.end_tick > *start_tick)
            .map(|section| section.id.to_canonical_string())
            .collect();
        if affected.is_empty() {
            continue;
        }
        warnings.push(serde_json::json!({
            "code": "deleteRangeSectionsNotRippled",
            "message": format!(
                "deleteRange trackIds 为子集（{} / {} 轨）：仅选中轨内容关缝平移，{} 个段落（sections）保持原位未波纹，未选轨摆放亦不动；如需全局时间波纹请省略 trackIds 或列全全部轨",
                ids.len(),
                project.tracks.len(),
                affected.len()
            ),
            "startTick": start_tick,
            "endTick": end_tick,
            "selectedTrackCount": ids.len(),
            "trackCount": project.tracks.len(),
            "sectionCount": affected.len(),
            "sectionIds": affected.iter().take(8).collect::<Vec<_>>(),
        }));
    }
    warnings
}

#[allow(clippy::too_many_arguments)]
fn compile_inner_tracked(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    mut param_echoes: Option<&mut Vec<ParamEcho>>,
    mut is_deleted_in_history: impl FnMut(&EntityId, &EntityId) -> bool,
    tracking: &mut CompileTracking,
    locale: Locale,
) -> Result<CompiledOps, Fault> {
    if ops
        .iter()
        .any(|op| matches!(op, NoteOp::DeleteRange { .. }))
    {
        if ops.len() != 1 {
            return Err(fault_json!(invalid_param,
                "`deleteRange` 是多轨结构操作，必须作为本次 `ops` 的唯一操作（不得与其它 op 混批）；整批已原子拒绝，工程未修改",
                "reason": "deleteRangeRequiresSoloOp",
                "hint": "把 `deleteRange` 单独作为 `ops:[{kind:\"deleteRange\",startTick,endTick,trackIds?}]` 调用；其它编辑另起一次调用"));
        }
        if let [
            NoteOp::DeleteRange {
                start_tick,
                end_tick,
                track_ids,
            },
        ] = ops
        {
            let compiled =
                compile_delete_range(project, *start_tick, *end_tick, track_ids.as_deref())?;
            return Ok((compiled, None, Vec::new()));
        }
    }
    let self_addressed_only = NoteOp::all_ops_address_their_own_track(ops);
    let reads_clip = NoteOp::envelope_clip_required(ops);
    let pool_only_remove = matches!(ops, [NoteOp::RemoveClip]) && track_id == &EntityId::default();
    let track = if self_addressed_only || pool_only_remove {
        None
    } else {
        Some(
            project
                .track(track_id)
                .map_err(|error| from_model("音轨查找", &error))?,
        )
    };
    let entry = if self_addressed_only || !reads_clip {
        None
    } else {
        Some(
            project
                .clip_pool
                .get(clip_id)
                .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?,
        )
    };
    if ops.iter().any(NoteOp::is_note_level)
        && entry.is_some_and(|entry| entry.content.notes().is_none())
    {
        return Err(Fault::clip_not_midi(
            clip_id.to_canonical_string(),
            format!("片段 {clip_id} 不是 MIDI 片段, 没有音符集合"),
            if ops
                .iter()
                .any(|op| matches!(op, NoteOp::QuantizeClip { .. }))
            {
                AUDIO_CLIP_ALIGN_HINT
            } else {
                NOTE_OP_NEEDS_MIDI_HINT
            },
        ));
    }

    // T-FIX-2020346：track/section 名按批后终态查重（互换合法、同新名整批拒），
    // 必须在逐 op 编译/模拟之前判，错误自带冲突 opIndex。
    validate_batch_final_uniqueness(project, ops)?;
    // ISS-MY88NOJA-AE5998：纯音轨元数据批次不需要整工程克隆做逐 op 模拟；
    // 只需在本地维护同轨新旧值（同批多次改名/改色按序覆盖），行为与模拟一致。
    if !ops.is_empty()
        && ops.iter().all(|op| {
            matches!(
                op,
                NoteOp::SetTrackName { .. } | NoteOp::SetTrackColor { .. }
            )
        })
    {
        let mut compiled = Vec::with_capacity(ops.len());
        let mut no_op_count = 0usize;
        let mut no_op_op_indices = Vec::new();
        let mut names: BTreeMap<EntityId, String> = BTreeMap::new();
        let mut colors: BTreeMap<EntityId, Option<String>> = BTreeMap::new();
        for (parent_idx, op) in ops.iter().enumerate() {
            match op {
                NoteOp::SetTrackName {
                    track_id, new_name, ..
                } => {
                    let track =
                        require_track(project, track_id, "trackNotFound", "没有名字可以改")?;
                    reject_master_name_alias(project, new_name, Some(*track_id))?;
                    let old_name = names
                        .get(track_id)
                        .cloned()
                        .unwrap_or_else(|| track.name.clone());
                    let compiled_op = Op::SetTrackName {
                        track_id: *track_id,
                        old_name,
                        new_name: new_name.clone(),
                    };
                    if let Some(compiled_op) = filter_same_value_ops(compiled_op, &mut no_op_count)
                    {
                        compiled.push(compiled_op);
                    } else {
                        no_op_op_indices.push(parent_idx);
                    }
                    names.insert(*track_id, new_name.clone());
                }
                NoteOp::SetTrackColor {
                    track_id,
                    new_color,
                    ..
                } => {
                    let track =
                        require_track(project, track_id, "trackNotFound", "没有色标可以改")?;
                    let old_color = colors
                        .get(track_id)
                        .cloned()
                        .unwrap_or_else(|| track.color.clone());
                    let compiled_op = Op::SetTrackColor {
                        track_id: *track_id,
                        old_color,
                        new_color: new_color.clone(),
                    };
                    if let Some(compiled_op) = filter_same_value_ops(compiled_op, &mut no_op_count)
                    {
                        compiled.push(compiled_op);
                    } else {
                        no_op_op_indices.push(parent_idx);
                    }
                    colors.insert(*track_id, new_color.clone());
                }
                _ => unreachable!("已确认仅含音轨元数据形态"),
            }
        }
        return Ok((compiled, None, no_op_op_indices));
    }
    let mut compiled = Vec::with_capacity(ops.len());
    let structural_fast = ops.iter().all(|op| {
        matches!(
            op,
            NoteOp::SetClipPlacementLoop { .. }
                | NoteOp::SetTransportConfig { .. }
                | NoteOp::SetSection { .. }
                | NoteOp::RemoveSection { .. }
        )
    });
    // 批前工程留作身份碰撞时判定占用者来源（同批先创建 vs 调用前既存）。
    let initial_project = project;
    // T-FIX-2021313：批前现存摆放的 cue 编号唯一性已由
    // validate_batch_final_uniqueness 按批后终态判定（同批互换合法），
    // 逐 op 编译守卫只兜批内新建摆放（duplicateTrack 派生等不在终态
    // 表内者），避免中间态误拒互换、又不放过终态表看不见的撞号。
    let known_cue_placements: BTreeSet<EntityId> = project
        .tracks
        .values()
        .flat_map(|track| track.clips.keys().copied())
        .collect();
    let mut project = if structural_fast {
        project.clone_structural_skeleton()
    } else {
        project.clone()
    };
    let mut used_ids: Option<std::collections::HashSet<EntityId>> = None;
    // 栈元素第三项 = 该 op 的目标片段覆盖（`None` = 顶层 `clipId`）；
    // `retrogradeClip` 的 `clipIds` 批量在此扇出为逐片段子 op 并带上覆盖，
    // 展开出的音符级子 op 继承同一覆盖（T-FIX-2020597）。
    // 第四项 = `addNotes`/`addChord` 展开出的音符在 `notes[]` 里的下标
    // （身份碰撞时点名 `notes[i]`；非批量加音为 `None`）。
    let mut stack: Vec<CompileStackItem> = ops
        .iter()
        .cloned()
        .enumerate()
        .rev()
        .map(|(index, op)| {
            let origin = tracking.origins.get(index).cloned();
            let source_index = origin.as_ref().map_or(index, |origin| origin.source_index);
            (source_index, op, None, None, origin)
        })
        .collect();
    let mut batch_deleted: BTreeSet<(EntityId, EntityId)> = BTreeSet::new();
    let mut auto_wired_add_track_nodes: Vec<EntityId> = Vec::new();
    while let Some((parent_idx, current_op, clip_override, note_index, origin)) = stack.pop() {
        tracking.current_op_index = parent_idx;
        tracking.current_origin = origin.clone();
        // T-FIX-2020318：insertTime 一次调用编译成一批 placements/sections/automation
        // 的现有模型 op，由 Op::Batch 单条历史提交 / 单步撤销原子施加。
        if let NoteOp::InsertTime {
            at_tick,
            delta_ticks,
        } = &current_op
        {
            let ripple_ops = compile_insert_time_ops(&project, *at_tick, *delta_ticks)?;
            for op in &ripple_ops {
                if let Err(error) = op.apply(&mut project) {
                    return Err(sim_failure_fault(&error, parent_idx, origin.as_ref()));
                }
            }
            compiled.extend(ripple_ops);
            continue;
        }
        // T-FIX-2020313：无选区整片段移调/平移编译成一条紧凑
        // `Op::ShiftClipNotes`，不再展开成 N 条 MoveNote —— 大片段
        // 拖拽每步的历史体积与编译成本从 O(N) 条 op 降为 O(1) 条
        // （apply 仍一次遍历音符校验+平移）。有选区走原展开路径。
        let compact_shift = match &current_op {
            NoteOp::TransposeClip {
                delta_pitch,
                selection,
            } if selection.is_empty() => Some((0i64, i16::from(*delta_pitch))),
            NoteOp::ShiftClip {
                delta_tick,
                delta_pitch,
                selection,
            } if selection.is_empty() => Some((*delta_tick, i16::from(*delta_pitch))),
            _ => None,
        };
        if let Some((delta_tick, delta_pitch)) = compact_shift {
            let notes = project
                .clip_pool
                .get(clip_id)
                .and_then(|clip| clip.content.notes())
                .ok_or_else(|| {
                    Fault::clip_not_found_msg(format!(
                        "片段 {clip_id} 不是 MIDI 片段, 没有音符集合"
                    ))
                })?;
            if !notes.is_empty() {
                let mut min_start = u64::MAX;
                let mut min_pitch = u8::MAX;
                for note in notes.values() {
                    min_start = min_start.min(note.start_tick);
                    min_pitch = min_pitch.min(note.pitch);
                    let shifted_pitch = i16::from(note.pitch) + delta_pitch;
                    if !(0..=i16::from(MIDI_PITCH_MAX)).contains(&shifted_pitch) {
                        return Err(fault_json!(out_of_range, format!(
                                "平移后音高越界: {} + {} = {shifted_pitch}",
                                note.pitch, delta_pitch
                            ), "noteId": note.id.to_canonical_string(), "pitch": note.pitch, "deltaPitch": delta_pitch));
                    }
                    let shifted_tick = i128::from(note.start_tick) + i128::from(delta_tick);
                    if !(0..=i128::from(u64::MAX)).contains(&shifted_tick) {
                        return Err(fault_json!(out_of_range, format!(
                                "平移后 tick 越界: {} + {} = {shifted_tick}",
                                note.start_tick, delta_tick
                            ), "noteId": note.id.to_canonical_string(), "startTick": note.start_tick, "deltaTick": delta_tick));
                    }
                }
                let compiled_op = Op::ShiftClipNotes {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    delta_tick,
                    delta_pitch,
                    from_min_start_tick: Some(min_start),
                    from_min_pitch: Some(min_pitch),
                };
                if let Err(error) = compiled_op.apply(&mut project) {
                    return Err(sim_failure_fault(&error, parent_idx, origin.as_ref()));
                }
                compiled.push(compiled_op);
            }
            continue;
        }
        if let NoteOp::RetrogradeClip {
            selection,
            clip_ids: Some(targets),
        } = &current_op
        {
            // 先逐个核目标存在且为 MIDI 片段：未知/非 MIDI 响亮拒绝且整批
            // 原子不施加（重复 id 已在解析期由 `parse_clip_ids` 拒绝）。
            for target in targets {
                let entry = project.clip_pool.get(target).ok_or_else(|| {
                    fault_json!(
                        entity_not_found,
                        format!("片段 {target} 不存在，无法执行 retrogradeClip"),
                        "reason": "retrogradeClipNotFound",
                        "clipId": target.to_canonical_string(),
                        "hint": "`clipIds` 必须列出现存 MIDI 片段 id（省略则用顶层 clipId）",
                    )
                })?;
                if entry.content.notes().is_none() {
                    return Err(Fault::clip_not_midi(
                        target.to_canonical_string(),
                        format!("片段 {target} 不是 MIDI 片段，无法执行 retrogradeClip"),
                        NOTE_OP_NEEDS_MIDI_HINT,
                    ));
                }
            }
            stack.extend(targets.iter().rev().map(|target| {
                (
                    parent_idx,
                    NoteOp::RetrogradeClip {
                        selection: selection.clone(),
                        clip_ids: None,
                    },
                    Some(*target),
                    None,
                    origin.clone(),
                )
            }));
            continue;
        }
        let effective_clip = clip_override.unwrap_or(*clip_id);
        if let Some(expanded) =
            expand_clip_level_op(&project, track_id, &effective_clip, &current_op)?
        {
            let batch_notes = matches!(
                current_op,
                NoteOp::AddChord { .. } | NoteOp::AddNotes { .. }
            );
            stack.extend(
                expanded
                    .into_iter()
                    .enumerate()
                    .rev()
                    .map(|(child_index, child)| {
                        (
                            parent_idx,
                            child,
                            clip_override,
                            if batch_notes {
                                Some(child_index)
                            } else {
                                note_index
                            },
                            origin.clone(),
                        )
                    }),
            );
            continue;
        }
        let op = &current_op;
        let compiled_op = match op {
            NoteOp::Add { note } => {
                // O(1) cached project-wide ID set instead of O(N) full scan per note.
                let ids = used_ids.get_or_insert_with(|| collect_all_entity_ids(&project));
                if !ids.insert(note.id) {
                    reject_cross_namespace_collision(
                        &project,
                        Some(initial_project),
                        note.id,
                        "noteId",
                        "note",
                        note_index,
                    )?;
                }
                Op::AddNote {
                    track_id: *track_id,
                    clip_id: effective_clip,
                    note: (**note).clone(),
                }
            }
            NoteOp::Delete {
                note_id,
                clip_id: op_clip_id,
            } => {
                let target_clip = op_clip_id.unwrap_or(effective_clip);
                let previous_note = match project.note(&target_clip, note_id) {
                    Ok(note) => note.clone(),
                    Err(yeban_model::ModelError::NoteNotFound { .. })
                        if batch_deleted.contains(&(target_clip, *note_id))
                            || is_deleted_in_history(&target_clip, note_id) =>
                    {
                        return Err(
                            fault_json!(conflict, format!("音符 {note_id} 已在当前活跃历史中被删除，不能重复删除"), "reason": "noteAlreadyDeleted",
                                "alreadyDeleted": true,
                                "stateChanged": false,
                                "noteId": note_id.to_canonical_string(),
                                "clipId": target_clip.to_canonical_string(),
                                "trackId": track_id.to_canonical_string(),
                                "nextStep": {
                                    "tool": "yeban_undo",
                                    "action": "若要恢复该音符，调用 yeban_undo 撤销最近一次编辑（仅当这次删除就是最近一步时直接恢复）；其后还有编辑时先确认再撤销",
                                },),
                        );
                    }
                    Err(error) => return Err(from_model("音符查找", &error)),
                };
                let _ = batch_deleted.insert((target_clip, *note_id));
                Op::DeleteNote {
                    track_id: *track_id,
                    clip_id: target_clip,
                    note_id: *note_id,
                    previous_note,
                }
            }
            NoteOp::Move {
                note_id,
                delta_tick,
                delta_pitch,
                clip_id: move_clip_id,
            } => {
                let target_clip = move_clip_id.unwrap_or(effective_clip);
                let current = project
                    .note(&target_clip, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                let shifted_pitch = i16::from(current.pitch) + i16::from(*delta_pitch);
                if !(0..=i16::from(MIDI_PITCH_MAX)).contains(&shifted_pitch) {
                    return Err(fault_json!(out_of_range, format!(
                            "平移后音高越界: {} + {} = {shifted_pitch}",
                            current.pitch, delta_pitch
                        ), "noteId": note_id.to_canonical_string(), "pitch": current.pitch, "deltaPitch": delta_pitch));
                }
                let shifted_tick = i128::from(current.start_tick) + i128::from(*delta_tick);
                if !(0..=i128::from(u64::MAX)).contains(&shifted_tick) {
                    return Err(fault_json!(out_of_range, format!(
                            "平移后 tick 越界: {} + {} = {shifted_tick}",
                            current.start_tick, delta_tick
                        ), "noteId": note_id.to_canonical_string(), "startTick": current.start_tick, "deltaTick": delta_tick));
                }
                Op::MoveNote {
                    track_id: *track_id,
                    clip_id: target_clip,
                    note_id: *note_id,
                    delta_tick: *delta_tick,
                    delta_pitch: *delta_pitch,
                    from_start_tick: Some(current.start_tick),
                    from_pitch: Some(current.pitch),
                }
            }
            NoteOp::TransposeClip { .. }
            | NoteOp::ShiftClip { .. }
            | NoteOp::ScaleSnapClip { .. }
            | NoteOp::ModeTransformClip { .. }
            | NoteOp::QuantizeClip { .. }
            | NoteOp::InvertClip { .. }
            | NoteOp::RetrogradeClip { .. }
            | NoteOp::SplitNote { .. }
            | NoteOp::MergeNotes { .. }
            | NoteOp::HumanizeClip { .. }
            | NoteOp::VelocityShapeClip { .. }
            | NoteOp::ChordStaggerClip { .. }
            | NoteOp::AddChord { .. }
            | NoteOp::AddNotes { .. }
            | NoteOp::DeleteRange { .. } => {
                continue;
            }
            NoteOp::DuplicateClip {
                clip_id: op_clip_id,
                new_clip_id,
                name,
                track_id: target_track_id,
                start_tick,
                duration_ticks,
            } => {
                // ISS-MYA0PDGK-2EACD9：op 自带 `clipId` 时以它为源（同批可
                // 复制不同源片段），省略才读顶层信封 `clipId`/`clipName`。
                let source_id = op_clip_id.unwrap_or(*clip_id);
                let source = project
                    .clip_pool
                    .get(&source_id)
                    .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {source_id}")))?;
                let resolved_name = name
                    .clone()
                    .unwrap_or_else(|| format!("{} copy", source.name));
                let new_id = new_clip_id.unwrap_or_else(|| {
                    deterministic_id(&format!(
                        "clip-copy:{}:{resolved_name}",
                        source_id.to_canonical_string()
                    ))
                });
                if project.clip_pool.contains_key(&new_id) {
                    let same_call = holder_created_in_same_call(Some(initial_project), new_id);
                    return Err(fault_json!(conflict, if same_call {
                            format!(
                                "同一次调用里先前的操作已经创建了身份 {new_id} 的片段, \
                                 `duplicateClip` 不覆盖同批刚创建的片段"
                            )
                        } else {
                            format!(
                                "片段池里已经有身份 {new_id}, `duplicateClip` 不覆盖既有片段"
                            )
                        }, "clipId": new_id.to_canonical_string(),
                            "reason": "clipAlreadyExists",
                            "holderOrigin": holder_origin_name(same_call),));
                }
                reject_cross_namespace_collision(
                    &project,
                    Some(initial_project),
                    new_id,
                    "clipId",
                    "clip",
                    None,
                )?;
                let mut copied_content = source.content.clone();
                if let ClipContent::Midi { notes } = &mut copied_content {
                    let old_notes = std::mem::take(notes);
                    let mut used: std::collections::HashSet<EntityId> =
                        collect_all_entity_ids(&project).into_iter().collect();
                    used.extend(old_notes.keys().copied());
                    for (old_id, mut note) in old_notes {
                        let mut salt = 0_u64;
                        let mut fresh = deterministic_id(&format!(
                            "clip-copy-note:{}:{}:{salt}",
                            new_id.to_canonical_string(),
                            old_id.to_canonical_string()
                        ));
                        while used.contains(&fresh) {
                            salt = salt.saturating_add(1);
                            fresh = deterministic_id(&format!(
                                "clip-copy-note:{}:{}:{salt}",
                                new_id.to_canonical_string(),
                                old_id.to_canonical_string()
                            ));
                        }
                        used.insert(fresh);
                        note.id = fresh;
                        notes.insert(fresh, note);
                    }
                }
                let mut batch_ops = vec![Op::AddClip {
                    clip: ClipPoolEntry {
                        id: new_id,
                        name: resolved_name,
                        content: copied_content,
                    },
                }];
                if let (Some(target_track), Some(start)) = (target_track_id, start_tick) {
                    let target = project
                        .track(target_track)
                        .map_err(|error| from_model("音轨查找", &error))?;
                    reject_non_content_placement_target(&project, *target_track, target)?;
                    let source_placement = project
                        .tracks
                        .get(target_track)
                        .and_then(|t| t.clips.values().find(|p| p.clip_id == source_id))
                        .or_else(|| {
                            project
                                .tracks
                                .values()
                                .flat_map(|t| t.clips.values())
                                .find(|p| p.clip_id == source_id)
                        });
                    let span = match *duration_ticks {
                        Some(explicit) => explicit,
                        None => {
                            if let Some(src) = source_placement
                                && src.duration_ticks > 0
                            {
                                src.duration_ticks
                            } else if let Some(midi_span) =
                                source.content.notes().and_then(|notes| {
                                    notes
                                        .values()
                                        .map(|note| note.start_tick + note.duration_ticks)
                                        .max()
                                })
                            {
                                if midi_span == 0 {
                                    return Err(fault_json!(invalid_param, format!(
                                            "`{DUPLICATE_CLIP_KIND}` 的源片段 {source_id} 是空 MIDI 片段且无摆放时长，推不出摆放长度；请显式给出 `{DUPLICATE_CLIP_DURATION_FIELD}`"
                                        ), "reason": "durationNotDerivable",
                                            "clipId": source_id.to_canonical_string(),
                                            "hint": format!("给 `{DUPLICATE_CLIP_DURATION_FIELD}`（≥ 1）再摆放"),));
                                }
                                midi_span
                            } else if matches!(source.content, ClipContent::Midi { .. }) {
                                return Err(fault_json!(invalid_param, format!(
                                        "`{DUPLICATE_CLIP_KIND}` 的源片段 {source_id} 是空 MIDI 片段且无摆放时长，推不出摆放长度；请显式给出 `{DUPLICATE_CLIP_DURATION_FIELD}`"
                                    ), "reason": "durationNotDerivable",
                                        "clipId": source_id.to_canonical_string(),
                                        "hint": format!("给 `{DUPLICATE_CLIP_DURATION_FIELD}`（≥ 1）再摆放"),));
                            } else {
                                let beats = f64::from(project.time_signature.numerator) * 4.0
                                    / f64::from(project.time_signature.denominator.max(1));
                                (beats * yeban_model::PPQ as f64).round().max(1.0) as u64
                            }
                        }
                    };
                    let is_audio = matches!(source.content, ClipContent::Audio { .. });
                    let (
                        inherited_loop,
                        inherited_muted,
                        inherited_solo,
                        inherited_offset,
                        inherited_source_start,
                    ) = match source_placement {
                        Some(src) => {
                            let mut loop_cfg = src.loop_config;
                            if loop_cfg.enabled {
                                loop_cfg.end_tick = loop_cfg.end_tick.min(span);
                                if loop_cfg.start_tick >= span
                                    || loop_cfg.end_tick <= loop_cfg.start_tick
                                {
                                    loop_cfg = LoopConfig::default();
                                }
                            }
                            (
                                loop_cfg,
                                src.muted,
                                src.solo,
                                src.offset_samples,
                                src.source_start_samples,
                            )
                        }
                        None => (LoopConfig::default(), false, false, None, None),
                    };
                    let (inherited_fade_in, inherited_fade_out) = if is_audio {
                        match source_placement {
                            Some(src) => (
                                src.fade_in_ticks.map(|f| f.min(span)),
                                src.fade_out_ticks.map(|f| f.min(span)),
                            ),
                            None => (None, None),
                        }
                    } else {
                        (None, None)
                    };
                    let placement = ClipPlacement {
                        id: deterministic_id(&placement_label(
                            &new_id.to_canonical_string(),
                            &target_track.to_canonical_string(),
                            *start,
                        )),
                        clip_id: new_id,
                        start_tick: *start,
                        duration_ticks: span,
                        loop_config: inherited_loop,
                        muted: inherited_muted,
                        solo: inherited_solo,
                        offset_samples: inherited_offset,
                        fade_in_ticks: inherited_fade_in,
                        fade_out_ticks: inherited_fade_out,
                        source_start_samples: inherited_source_start,
                    };
                    placement
                        .validate()
                        .map_err(|error| from_model("摆放校验", &error))?;
                    batch_ops.push(Op::AddClipPlacement {
                        track_id: *target_track,
                        placement,
                    });
                }
                Op::Batch {
                    ops: batch_ops,
                    description: format!(
                        "duplicateClip {} → {}",
                        source_id.to_canonical_string(),
                        new_id.to_canonical_string()
                    ),
                }
            }
            NoteOp::Velocity {
                note_id,
                velocity,
                clip_id: op_clip_id,
            } => {
                let target_clip = op_clip_id.unwrap_or(effective_clip);
                let current = project
                    .note(&target_clip, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::ModifyNoteVelocity {
                    track_id: *track_id,
                    clip_id: target_clip,
                    note_id: *note_id,
                    old_vel: current.velocity,
                    new_vel: *velocity,
                }
            }
            NoteOp::SetTiming {
                note_id,
                start_tick,
                duration_ticks,
            } => {
                let current = project
                    .note(&effective_clip, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::SetNoteTiming {
                    track_id: *track_id,
                    clip_id: effective_clip,
                    note_id: *note_id,
                    old_start_tick: current.start_tick,
                    old_duration_ticks: current.duration_ticks,
                    new_start_tick: *start_tick,
                    new_duration_ticks: *duration_ticks,
                }
            }
            NoteOp::SetNoteExpression {
                note_id,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
            } => {
                let current = project
                    .note(&effective_clip, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::SetNoteExpression {
                    track_id: *track_id,
                    clip_id: effective_clip,
                    note_id: *note_id,
                    old_probability: current.probability,
                    old_ratchet: current.ratchet,
                    old_micro_timing_ticks: current.micro_timing_ticks,
                    new_probability: *new_probability,
                    new_ratchet: *new_ratchet,
                    new_micro_timing_ticks: *new_micro_timing_ticks,
                }
            }
            NoteOp::SetNotePitchShape {
                note_id,
                new_bend,
                new_slide,
            } => {
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::SetNotePitchShape {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    old_bend: current.pitch_bend_curve.clone(),
                    old_slide: current.slide,
                    new_bend: new_bend.clone(),
                    new_slide: *new_slide,
                }
            }
            NoteOp::SetNotePitchBendPoint {
                note_id,
                tick,
                cents,
            } => {
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                let old_cents = current
                    .pitch_bend_curve
                    .iter()
                    .find_map(|&(t, cents)| (t == *tick).then_some(cents));
                if old_cents.is_none() && cents.is_none() {
                    return Err(
                        fault_json!(entity_not_found, format!("音符 {note_id} 的弯音曲线在 tick {tick} 没有点, 没有东西可以删除"), "reason": "pitchBendPointNotFound",
                            "tick": tick,
                            "hint": "曲线现值由 `yeban_query_project` 的 `pitchBendCurve` 报出; 新增请用整数音分, 删除用 null",),
                    );
                }
                Op::SetNotePitchBendPoint {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    tick: *tick,
                    old_cents,
                    new_cents: *cents,
                }
            }
            NoteOp::SetNoteDetune {
                note_id,
                detune_cents,
            } => {
                let current = project
                    .note(clip_id, note_id)
                    .map_err(|error| from_model("音符查找", &error))?;
                Op::SetNoteDetune {
                    track_id: *track_id,
                    clip_id: *clip_id,
                    note_id: *note_id,
                    old_detune_cents: current.detune_cents,
                    new_detune_cents: *detune_cents,
                }
            }
            NoteOp::SetParam {
                lane,
                value,
                delta,
                track_id: op_track_id,
            } => match compile_set_param(&project, track_id, lane, *value, *delta, *op_track_id) {
                Ok((compiled, echo)) => {
                    if let (Some(echoes), Some(mut echo)) = (param_echoes.as_deref_mut(), echo) {
                        echo.op_index = origin
                            .as_ref()
                            .map_or(parent_idx, |origin| origin.source_index);
                        echoes.push(echo);
                    }
                    compiled
                }
                Err(fault) => {
                    let fault = match &origin {
                        Some(origin) => attribute_fault(fault, origin),
                        None => fault,
                    };
                    // 坏 op 级 `trackId`（trackNotFound）的失败归因到
                    // `ops[i].trackId` 与实参值，避免恢复层按 `field: trackId`
                    // 把 `received` 回填成顶层有效 id（ISS-MYA30JLQ-B246A5）；
                    // 其它失败（槽位越界等）保持原有字段，不额外膨胀响应。
                    let fault = match (op_track_id, fault) {
                        (
                            Some(op_id),
                            Fault::Domain {
                                code,
                                message,
                                data,
                            },
                        ) if matches!(
                            data.as_ref()
                                .and_then(Value::as_object)
                                .and_then(|map| map.get("reason"))
                                .and_then(Value::as_str),
                            Some("trackNotFound")
                        ) =>
                        {
                            let mut data = match data {
                                Some(Value::Object(map)) => map,
                                _ => Map::new(),
                            };
                            let path = format!("ops[{parent_idx}].trackId");
                            let actual = op_id.to_canonical_string();
                            data.insert("field".to_owned(), Value::from(path.clone()));
                            data.insert("path".to_owned(), Value::from(path));
                            data.insert("received".to_owned(), Value::from(actual.clone()));
                            data.insert("trackId".to_owned(), Value::from(actual));
                            Fault::Domain {
                                code,
                                message,
                                data: Some(Value::Object(data)),
                            }
                        }
                        (_, fault) => fault,
                    };
                    tracking.collected_failures.push((parent_idx, fault));
                    continue;
                }
            },
            NoteOp::SetTrackFlag {
                flag,
                value,
                track_id: op_track_id,
            } => {
                let target_track = op_track_id.unwrap_or(*track_id);
                let current = match op_track_id {
                    Some(_) => project
                        .track(&target_track)
                        .map_err(|error| from_model("音轨查找", &error))?,
                    None => track.expect("批内有回退形态时必查顶层音轨"),
                };
                if is_master_bus_track(&project, target_track, current)
                    && let Some(reason) = flag.master_guard_reason(*value)
                {
                    let (message, hint) = match flag {
                        TrackFlag::Mute => (
                            format!(
                                "Master 主总线轨 `{target_track}` 不能静音：静音主总线会让整曲渲染归零；整批已原子拒绝，未改任何轨"
                            ),
                            "从 `trackIds`/`ops` 里移除 masterBusTrackId 后重试；要静音请逐轨 mute 普通轨/AuxReturn。存量工程若 Master 已 mute，用 `setTrackMute` `value: false` 解静音（放行）",
                        ),
                        TrackFlag::Solo => (
                            format!(
                                "Master 主总线轨 `{target_track}` 不能独奏：主总线是唯一的声学出口，solo 它没有可听语义；整批已原子拒绝，未改任何轨"
                            ),
                            "从 `trackIds`/`ops` 里移除 masterBusTrackId 后重试；要独奏请 solo 普通轨/AuxReturn。存量工程若 Master 已 solo，用 `setTrackSolo` `value: false` 清除（放行）",
                        ),
                        TrackFlag::Polarity => (
                            format!(
                                "Master 主总线轨 `{target_track}` 不支持极性反转：渲染器不消费主总线 polarity，写入只会成为静默无效状态"
                            ),
                            "请对具体音轨/辅助返回轨设置极性；Master 轨极性反转目前不可实现，拒绝假成功",
                        ),
                    };
                    return Err(fault_json!(invalid_param, message, "reason": reason,
                            "kind": flag.kind_name(),
                            "trackId": target_track.to_canonical_string(),
                            "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
                            "trackKind": "Master",
                            "value": *value,
                            "stateChanged": false,
                            "hint": hint));
                }
                flag.compile(target_track, flag.read(current), *value)
            }
            NoteOp::SetTrackDelay {
                track_id: op_track_id,
                delay_samples,
                delay_ms,
            } => {
                let target_track = op_track_id.unwrap_or(*track_id);
                let current = match op_track_id {
                    Some(_) => project
                        .track(&target_track)
                        .map_err(|error| from_model("音轨查找", &error))?,
                    None => track.expect("批内有回退形态时必查顶层音轨"),
                };
                let new_delay_samples = match (delay_samples, delay_ms) {
                    (Some(samples), None) => *samples,
                    (None, Some(ms)) => {
                        let hz = f64::from(project.sample_rate().hz());
                        (ms * hz / 1000.0).round() as i32
                    }
                    _ => unreachable!("parse_one 已保证二选一恰好一个"),
                };
                if !(-yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES
                    ..=yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES)
                    .contains(&new_delay_samples)
                {
                    let max = yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES;
                    return Err(fault_json!(out_of_range, locale.render(
                            Msg::TrackDelayOutOfRange,
                            &[
                                &new_delay_samples.to_string(),
                                &max.to_string(),
                                &max.to_string(),
                            ],
                        ), "field": "delaySamples",
                            "reason": "trackDelayOutOfRange",
                            "received": new_delay_samples,
                            "min": -max,
                            "max": max,
                            "stateChanged": false));
                }
                Op::SetTrackDelay {
                    track_id: target_track,
                    old_delay_samples: current.delay_samples.unwrap_or(0),
                    new_delay_samples,
                }
            }
            NoteOp::SetTrackTune {
                track_id: op_track_id,
                new_tune_cents,
                ..
            } => {
                let target_track = op_track_id.unwrap_or(*track_id);
                let current = match op_track_id {
                    Some(_) => project
                        .track(&target_track)
                        .map_err(|error| from_model("音轨查找", &error))?,
                    None => track.expect("批内有回退形态时必查顶层音轨"),
                };
                if !(-yeban_model::music::TRACK_TUNE_MAX_ABS_CENTS
                    ..=yeban_model::music::TRACK_TUNE_MAX_ABS_CENTS)
                    .contains(new_tune_cents)
                {
                    let max = yeban_model::music::TRACK_TUNE_MAX_ABS_CENTS;
                    return Err(fault_json!(out_of_range, locale.render(
                            Msg::TrackTuneOutOfRange,
                            &[
                                &new_tune_cents.to_string(),
                                &max.to_string(),
                                &max.to_string(),
                            ],
                        ), "field": "tuneCents",
                            "reason": "trackTuneOutOfRange",
                            "received": *new_tune_cents,
                            "min": -max,
                            "max": max,
                            "stateChanged": false));
                }
                Op::SetTrackTune {
                    track_id: target_track,
                    old_tune_cents: current.tune_offset_cents.unwrap_or(0.0),
                    new_tune_cents: *new_tune_cents,
                }
            }
            NoteOp::SetTempo { new_bpm, .. } => {
                if !new_bpm.is_finite()
                    || !(yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM)
                        .contains(new_bpm)
                {
                    return Err(fault_json!(invalid_param, format!(
                            "速度必须在 {}..={} BPM 且有限, 实际收到 {new_bpm}",
                            yeban_model::project::MIN_BPM,
                            yeban_model::project::MAX_BPM
                        ), "reason": "bpmOutOfRange",
                            "received": new_bpm,
                            "min": yeban_model::project::MIN_BPM,
                            "max": yeban_model::project::MAX_BPM,));
                }
                Op::SetTempo {
                    old_bpm: project.bpm,
                    new_bpm: *new_bpm,
                }
            }
            NoteOp::SetTrackName { .. } | NoteOp::SetTrackColor { .. } => {
                compile_track_metadata_op(&project, op)?.expect("音轨元数据形态必须编译出一条 Op")
            }
            NoteOp::SetClipPlacementDuration {
                track_id,
                placement_id,
                new_duration_ticks,
                ..
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以改长度",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                if placement.loop_config.enabled
                    && *new_duration_ticks > 0
                    && placement.loop_config.end_tick > *new_duration_ticks
                {
                    return Err(fault_json!(
                        invalid_param,
                        format!(
                            "新摆放时长 {} 小于已启用的循环终点 {}（循环区间必须落在摆放范围内；先改循环区间或关闭循环再缩短）",
                            new_duration_ticks, placement.loop_config.end_tick
                        ),
                        "field": format!("{}.{}", SET_CLIP_PLACEMENT_DURATION_KIND, SET_CLIP_PLACEMENT_DURATION_DURATION_FIELD),
                        "reason": "loopEndBeyondPlacement",
                        "placementId": placement_id.to_canonical_string(),
                        "loopEndTick": placement.loop_config.end_tick,
                        "received": new_duration_ticks,
                        "max": placement.duration_ticks
                    ));
                }
                Op::SetClipPlacementDuration {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_duration_ticks: placement.duration_ticks,
                    new_duration_ticks: *new_duration_ticks,
                }
            }
            NoteOp::SetClipPlacementOffset {
                track_id,
                placement_id,
                new_offset_samples,
                ..
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以改偏移",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                Op::SetClipPlacementOffset {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_offset_samples: placement.offset_samples.unwrap_or(0),
                    new_offset_samples: *new_offset_samples,
                }
            }
            NoteOp::SetClipPlacementCue {
                track_id,
                placement_id,
                name,
                number,
                notes,
                standby,
                overwrite,
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以写 cue",
                )?;
                if !track.clips.contains_key(placement_id) {
                    return Err(fault_json!(clip_not_found,
                        format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"),
                        "trackId": track_id.to_canonical_string(),
                        "placementId": placement_id.to_canonical_string(),
                        "reason": "clipPlacementNotFound",
                        "hint": clip_placement_not_found_hint(track, placement_id),));
                }
                let resolved_track_id = *track_id;
                let old_cue = project.placement_cues.get(placement_id).cloned();
                let mut merged = old_cue.clone().unwrap_or_default();
                if let Some(value) = name {
                    merged.name = value.clone().unwrap_or_default();
                }
                if let Some(value) = number {
                    merged.number = value.clone().unwrap_or_default();
                }
                if let Some(value) = notes {
                    merged.notes = value.clone().unwrap_or_default();
                }
                if let Some(value) = standby {
                    merged.standby = *value;
                }
                merged
                    .validate()
                    .map_err(|error| from_model("摆放 cue 校验", &error))?;
                // 同值/空操作不写入，不因存量编号冲突被拦（过滤在
                // filter_same_value_ops 统一做）；真改值才查编号唯一。
                // 批前现存摆放已按批后终态判定（T-FIX-2021313，同批互换
                // 编号合法），此处只兜批内新建摆放的逐 op 撞号。
                if !known_cue_placements.contains(placement_id)
                    && old_cue.as_ref() != (!merged.is_empty()).then_some(&merged)
                    && let Some((conflict_id, conflict_cue)) =
                        project.conflicting_placement_cue_number(*placement_id, &merged.number)
                {
                    return Err(fault_json!(conflict,
                        format!(
                            "placement {placement_id} 的 cue 编号 `{}` 与已有 placement {conflict_id} 的 cue 编号 `{}`（名称 `{}`）重复；cue 编号在工程内唯一（trim 后 ASCII 大小写不敏感，空编号不参与），整批已原子拒绝，工程状态未变",
                            merged.number, conflict_cue.number, conflict_cue.name
                        ),
                        "reason": "duplicatePlacementCueNumber",
                        "placementId": placement_id.to_canonical_string(),
                        "conflictingPlacementId": conflict_id.to_canonical_string(),
                        "number": merged.number.clone(),
                        "numberKey": yeban_model::PlacementCue::number_uniqueness_key(&merged.number),
                        "existingNumber": conflict_cue.number.clone(),
                        "existingName": conflict_cue.name.clone(),
                        "stateChanged": false,
                        "nextStep": "改用工程内唯一的 cue 编号，或先给占用该编号的摆放改号/清除编号后重试；省略字段保留原值，null 清除",
                    ));
                }
                let new_cue = (!merged.is_empty()).then_some(merged);
                // T-FIX-2021429（ISS-MYCSFAQU-F12279）：清除不存在的 cue
                // （从未设置、或已清除后重复清除；old/new 同为 None）
                // 是删除不存在的目标，必须响亮报错，不得以 success 加
                // noOp warning 假成功——调用方按 isError 判定会把无效
                // 操作当成真删除。取代 T-FIX-2021009 对该形态的 no-op
                // 口径；既有 cue 的同值重写与清已空字段仍走 no-op。
                if old_cue.is_none() && new_cue.is_none() {
                    return Err(fault_json!(conflict,
                        format!(
                            "placement {placement_id} 没有 cue 可清除（从未设置或已被清除）；重复清除不存在的 cue 已拒绝，整批已原子拒绝，工程状态未变"
                        ),
                        "reason": "placementCueNotFound",
                        "placementId": placement_id.to_canonical_string(),
                        "trackId": resolved_track_id.to_canonical_string(),
                        "cueExists": false,
                        "stateChanged": false,
                        "nextStep": "先查询该 placement 的 cue 是否存在并核对 placementId；确要新建 cue 请给非空 name/number/notes 或 standby:true",
                    ));
                }
                // 全清到全空（new_cue=None）同样是覆盖既有 cue，不得绕过
                // overwrite 守卫静默删除（T-FIX-2021419）。
                if let Some(old) = old_cue.as_ref()
                    && new_cue.as_ref() != Some(old)
                    && !overwrite
                {
                    let new = new_cue.clone().unwrap_or_default();
                    return Err(fault_json!(conflict,
                        format!(
                            "placement {placement_id} 已有 cue（名称 `{}`，编号 `{}`），本次写入将覆盖为（名称 `{}`，编号 `{}`）；覆盖既有 cue 默认拒绝，整批已原子拒绝，工程状态未变",
                            old.name, old.number, new.name, new.number
                        ),
                        "reason": "placementCueOverwrite",
                        "placementId": placement_id.to_canonical_string(),
                        "existingCue": {
                            "name": old.name,
                            "number": old.number,
                            "notes": old.notes,
                            "standby": old.standby,
                        },
                        "proposedCue": {
                            "name": new.name,
                            "number": new.number,
                            "notes": new.notes,
                            "standby": new.standby,
                        },
                        "existingName": old.name,
                        "existingNumber": old.number,
                        "proposedName": new.name,
                        "proposedNumber": new.number,
                        "changedFields": new.changed_fields_from(old),
                        "cueCleared": new_cue.is_none(),
                        "stateChanged": false,
                        "nextStep": "如确认覆盖既有 cue，请显式传 overwrite:true（回执 warnings 将披露旧值→新值）",
                    ));
                }
                Op::SetClipPlacementCue {
                    track_id: resolved_track_id,
                    placement_id: *placement_id,
                    old_cue,
                    new_cue,
                }
            }
            NoteOp::SetClipPlacementFade {
                track_id,
                placement_id,
                new_fade_in_ticks,
                new_fade_out_ticks,
                ..
            } => match compile_set_clip_placement_fade(
                &project,
                track_id,
                placement_id,
                *new_fade_in_ticks,
                *new_fade_out_ticks,
            ) {
                Ok(compiled) => compiled,
                Err(fault) => {
                    let fault = match &origin {
                        Some(origin) => attribute_fault(fault, origin),
                        None => fault,
                    };
                    tracking.collected_failures.push((parent_idx, fault));
                    continue;
                }
            },
            NoteOp::SetTrackSampler {
                track_id: op_track_id,
                new_sampler,
                ..
            } => {
                let resolved_track_id = match op_track_id {
                    Some(op_id) => {
                        if *track_id != EntityId::default() && *track_id != *op_id {
                            return Err(fault_json!(invalid_param,
                                format!("setTrackSampler 的 ops[].trackId ({op_id}) 与顶层 trackId ({track_id}) 不一致；两处同时出现必须指向同一条音轨"),
                                "reason": "trackIdConflict",
                                "field": "ops[].trackId",
                                "expected": track_id.to_canonical_string(),
                                "received": op_id.to_canonical_string(),));
                        }
                        *op_id
                    }
                    None => *track_id,
                };
                if resolved_track_id == EntityId::default() {
                    return Err(fault_json!(invalid_param,
                        "setTrackSampler 需要目标音轨：给 ops[].trackId 或顶层 trackId",
                        "reason": "trackIdRequired",
                        "field": "trackId"));
                }
                let track = require_track(
                    &project,
                    resolved_track_id,
                    "trackNotFound",
                    "没有采样器可以绑",
                )?;
                if new_sampler.is_some() && track.kind != yeban_model::TrackKind::Midi {
                    return Err(fault_json!(invalid_param,
                        format!("setTrackSampler 只能绑定 MIDI 音轨；音轨 {resolved_track_id} 的类型是 {:?}，未做任何修改", track.kind),
                        "reason": "samplerRequiresMidiTrack",
                        "field": "sampler",
                        "trackId": resolved_track_id.to_canonical_string(),
                        "trackKind": format!("{:?}", track.kind),
                        "hint": "采样器只对 MIDI / 乐器轨发声；音频轨与辅助/主总线轨没有采样器绑定"));
                }
                let new_sampler = new_sampler
                    .as_ref()
                    .map(|binding| yeban_model::SamplerBinding {
                        note_octave_override: binding.note_octave_override,
                        path: yeban_model::sampler_path::normalize_sampler_path_for_storage(
                            &super::sample_roots::library_root(),
                            &binding.path,
                        ),
                    });
                Op::SetTrackSampler {
                    track_id: resolved_track_id,
                    old_sampler: track.sampler.clone(),
                    new_sampler,
                }
            }
            NoteOp::SetClipPlacementMuted {
                track_id,
                placement_id,
                new_muted,
                ..
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以切换静音",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                Op::SetClipPlacementMuted {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_muted: placement.muted,
                    new_muted: *new_muted,
                }
            }
            NoteOp::SetClipPlacementSolo {
                track_id,
                placement_id,
                new_solo,
                ..
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以切换独奏",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                Op::SetClipPlacementSolo {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_solo: placement.solo,
                    new_solo: *new_solo,
                }
            }
            NoteOp::SetClipPlacementLoop {
                track_id,
                placement_id,
                new_loop_config,
                ..
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "placementTrackNotFound",
                    "没有摆放可以改循环",
                )?;
                let placement = track.clips.get(placement_id).ok_or_else(|| {
                    fault_json!(clip_not_found, format!("音轨 {track_id} 上没有身份 {placement_id} 的摆放"), "trackId": track_id.to_canonical_string(),
                            "placementId": placement_id.to_canonical_string(),
                            "reason": "clipPlacementNotFound",
                            "hint": clip_placement_not_found_hint(track, placement_id),)
                })?;
                if new_loop_config.enabled && new_loop_config.end_tick <= new_loop_config.start_tick
                {
                    // ISS-MY6NDIGR-BB317F: reject inverted or empty loop interval cleanly with explicit bounds.
                    return Err(fault_json!(
                        invalid_param,
                        format!(
                            "loopEndTick ({}) 必须严格大于 loopStartTick ({})",
                            new_loop_config.end_tick, new_loop_config.start_tick
                        ),
                        "field": format!("{}.{}", SET_CLIP_PLACEMENT_LOOP_KIND, LOOP_END_TICK_FIELD),
                        "reason": "loopRangeInverted",
                        "placementId": placement_id.to_canonical_string(),
                        "loopStartTick": new_loop_config.start_tick,
                        "loopEndTick": new_loop_config.end_tick,
                    ));
                }
                if new_loop_config.enabled
                    && placement.duration_ticks > 0
                    && new_loop_config.end_tick > placement.duration_ticks
                {
                    return Err(fault_json!(
                        invalid_param,
                        format!(
                            "loopEndTick {} 超过摆放时长 {}（循环区间必须落在摆放范围内，否则超出的循环终点不会生效）",
                            new_loop_config.end_tick, placement.duration_ticks
                        ),
                        "field": format!("{}.{}", SET_CLIP_PLACEMENT_LOOP_KIND, LOOP_END_TICK_FIELD),
                        "reason": "loopEndBeyondPlacement",
                        "placementId": placement_id.to_canonical_string(),
                        "durationTicks": placement.duration_ticks,
                        "received": new_loop_config.end_tick,
                        "max": placement.duration_ticks
                    ));
                }
                Op::SetClipPlacementLoop {
                    track_id: *track_id,
                    placement_id: *placement_id,
                    old_loop_config: placement.loop_config,
                    new_loop_config: *new_loop_config,
                }
            }
            NoteOp::SetDeviceBypassed {
                track_id,
                device_id,
                new_bypassed,
                ..
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "deviceTrackNotFound",
                    "没有设备链可以切换旁通",
                )?;
                let device = track
                    .devices
                    .iter()
                    .find(|device| device.id == *device_id)
                    .ok_or_else(|| {
                        fault_json!(entity_not_found, format!("音轨 {track_id} 的设备链里没有身份 {device_id} 的设备"), "trackId": track_id.to_canonical_string(),
                                "deviceId": device_id.to_canonical_string(),
                                "reason": "deviceNotFound",
                                "hint": "`yeban_query_project` 的 \
                                         `project.tracks.<trackId>.devices[].id` 逐槽报出设备身份，数组下标即槽位",)
                    })?;
                Op::SetDeviceBypassed {
                    track_id: *track_id,
                    device_id: *device_id,
                    old_bypassed: device.bypassed,
                    new_bypassed: *new_bypassed,
                }
            }
            NoteOp::SetDeviceName {
                track_id,
                device_id,
                new_name,
                ..
            } => {
                let track = require_track(
                    &project,
                    track_id,
                    "deviceTrackNotFound",
                    "没有设备链可以改名",
                )?;
                let device = track
                    .devices
                    .iter()
                    .find(|device| device.id == *device_id)
                    .ok_or_else(|| {
                        fault_json!(entity_not_found, format!("音轨 {track_id} 的设备链里没有身份 {device_id} 的设备"), "trackId": track_id.to_canonical_string(),
                                "deviceId": device_id.to_canonical_string(),
                                "reason": "deviceNotFound",
                                "hint": "`yeban_query_project` 的 \
                                         `project.tracks.<trackId>.devices[].id` 逐槽报出设备身份，数组下标即槽位",)
                    })?;
                Op::SetDeviceName {
                    track_id: *track_id,
                    device_id: *device_id,
                    old_name: device.name.clone(),
                    new_name: new_name.clone(),
                }
            }
            NoteOp::SetClipName {
                clip_id, new_name, ..
            } => {
                let clip = project
                    .clip_pool
                    .get(clip_id)
                    .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?;
                Op::SetClipName {
                    clip_id: *clip_id,
                    old_name: clip.name.clone(),
                    new_name: new_name.clone(),
                }
            }
            NoteOp::SetClipGain {
                clip_id,
                new_gain_db,
                ..
            } => {
                let clip = project
                    .clip_pool
                    .get(clip_id)
                    .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?;
                let ClipContent::Audio { gain_db, .. } = &clip.content else {
                    return Err(Fault::clip_not_audio(
                        clip_id.to_canonical_string(),
                        format!("片段 {clip_id} 不是音频片段, 没有 gain_db 可改"),
                        AUDIO_ONLY_OP_HINT,
                    ));
                };
                Op::SetClipGain {
                    clip_id: *clip_id,
                    old_gain_db: *gain_db,
                    new_gain_db: *new_gain_db,
                }
            }
            NoteOp::SetClipAudioExtras {
                clip_id,
                new_reverse,
                new_pan,
                new_send_db,
                new_stretch_ratio,
                new_pitch_shift_cents,
            } => {
                let clip = project
                    .clip_pool
                    .get(clip_id)
                    .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?;
                let ClipContent::Audio {
                    reverse,
                    pan,
                    send_db,
                    stretch_ratio,
                    pitch_shift_cents,
                    ..
                } = &clip.content
                else {
                    return Err(Fault::clip_not_audio(
                        clip_id.to_canonical_string(),
                        format!("片段 {clip_id} 不是音频片段, 没有混音附加参数或弹性参数可改"),
                        AUDIO_ONLY_OP_HINT,
                    ));
                };
                let extras = Op::SetClipAudioExtras {
                    clip_id: *clip_id,
                    old_reverse: *reverse,
                    old_pan: *pan,
                    old_send_db: *send_db,
                    new_reverse: new_reverse.unwrap_or(*reverse),
                    new_pan: new_pan.unwrap_or(*pan),
                    new_send_db: new_send_db.unwrap_or(*send_db),
                };
                if new_stretch_ratio.is_none() && new_pitch_shift_cents.is_none() {
                    extras
                } else {
                    let transform = Op::SetClipAudioTransform {
                        clip_id: *clip_id,
                        old_stretch_ratio: *stretch_ratio,
                        old_pitch_shift_cents: *pitch_shift_cents,
                        new_stretch_ratio: new_stretch_ratio.unwrap_or(*stretch_ratio),
                        new_pitch_shift_cents: new_pitch_shift_cents.unwrap_or(*pitch_shift_cents),
                    };
                    Op::Batch {
                        ops: vec![transform, extras],
                        description: format!(
                            "setClipAudioExtras {} (transform + mix)",
                            clip_id.to_canonical_string()
                        ),
                    }
                }
            }
            NoteOp::SetDeviceIrAsset {
                track_id,
                device_id,
                new_ir_asset,
            } => {
                let track = project
                    .tracks
                    .get(track_id)
                    .ok_or_else(|| Fault::invalid_param_msg(format!("音轨不存在: {track_id}")))?;
                let device = track
                    .devices
                    .iter()
                    .find(|d| d.id == *device_id)
                    .ok_or_else(|| Fault::invalid_param_msg(format!("设备不存在: {device_id}")))?;
                Op::SetDeviceIrAsset {
                    track_id: *track_id,
                    device_id: *device_id,
                    old_ir_asset: device.ir_asset.clone(),
                    new_ir_asset: new_ir_asset.clone(),
                }
            }
            NoteOp::SetAuthor { new_author, .. } => Op::SetAuthor {
                old_author: project.author.clone(),
                new_author: new_author.clone(),
            },
            NoteOp::SetTitle { new_title, .. } => Op::SetTitle {
                old_title: project.title.clone(),
                new_title: new_title.clone(),
            },
            NoteOp::SetLyrics {
                new_lines,
                lrc_text,
                ..
            } => {
                let resolved: Vec<yeban_model::lyrics::LyricLine> = match lrc_text {
                    Some(text) => yeban_model::lyrics::parse_lrc(
                        text,
                        &project.tempo(),
                        project.audio_config.sample_rate.hz(),
                    )
                    .map_err(|error| {
                        fault_json!(invalid_param, format!("`{SET_LYRICS_LRC_FIELD}` 解析失败: {error}"), "reason": "lyricsParseFailed")
                    })?,
                    None => new_lines.clone(),
                };
                yeban_model::lyrics::validate_lyrics(&resolved)
                    .map_err(|error| from_model("歌词校验", &error))?;
                Op::SetLyrics {
                    old_lines: project.lyrics.clone(),
                    new_lines: resolved,
                    // LRC 原文随 op 走：提案合并时按合并速度图重算 tick，
                    // 保持墙钟绝对时间（T-83）；lines 形态为 None。
                    lrc_text: lrc_text.clone(),
                }
            }
            NoteOp::SetTimeSignature {
                new_time_signature, ..
            } => {
                new_time_signature
                    .validate()
                    .map_err(|error| from_model("拍号校验", &error))?;
                Op::SetTimeSignature {
                    old_time_signature: project.time_signature,
                    new_time_signature: *new_time_signature,
                }
            }
            NoteOp::SetKeySignature {
                new_key_signature, ..
            } => {
                if let Some(ks) = new_key_signature {
                    ks.validate()
                        .map_err(|error| from_model("调号校验", &error))?;
                }
                Op::SetKeySignature {
                    old_key_signature: project.key_signature,
                    new_key_signature: *new_key_signature,
                }
            }
            NoteOp::SetTempoPoint { tick, new_bpm, .. } => {
                if *tick == 0 {
                    return Err(fault_json!(invalid_param, format!(
                            "`{SET_TEMPO_POINT_TICK_FIELD}` 必须 ≥ 1: tick 0 的时间点由 `{SET_TEMPO_KIND}` 形态写"
                        ), "reason": "tempoMapZeroTick",
                            "tick": tick,));
                }
                if new_bpm.is_some_and(|bpm| {
                    !bpm.is_finite()
                        || !(yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM)
                            .contains(&bpm)
                }) {
                    let bpm = new_bpm.unwrap_or(f64::NAN);
                    return Err(fault_json!(invalid_param, format!(
                            "速度映射点必须在 {}..={} BPM 且有限, 实际收到 {bpm}",
                            yeban_model::project::MIN_BPM,
                            yeban_model::project::MAX_BPM
                        ), "reason": "bpmOutOfRange",
                            "received": bpm,
                            "min": yeban_model::project::MIN_BPM,
                            "max": yeban_model::project::MAX_BPM,));
                }
                let old_bpm = project.tempo_map.get(tick).copied();
                if old_bpm.is_none() && new_bpm.is_none() {
                    return Err(fault_json!(entity_not_found, format!(
                            "工程的 `tempo_map` 里 tick {tick} 没有速度映射点, 没有东西可以删除"
                        ), "reason": "tempoPointNotFound",
                            "tick": tick,
                            "hint": "query yeban_query_project `tempo_map` for existing points; pass a number to add or null to delete",));
                }
                Op::SetTempoPoint {
                    tick: *tick,
                    old_bpm,
                    new_bpm: *new_bpm,
                }
            }
            NoteOp::SetTimeSignaturePoint {
                tick,
                new_time_signature,
                ..
            } => {
                if *tick == 0 {
                    return Err(fault_json!(invalid_param, format!(
                            "`{SET_TIME_SIGNATURE_POINT_TICK_FIELD}` 必须 ≥ 1: tick 0 的拍号由 `{SET_TIME_SIGNATURE_KIND}` 形态写"
                        ), "reason": "timeSignatureMapZeroTick",
                            "tick": tick,));
                }
                if let Some(ts) = new_time_signature {
                    ts.validate()
                        .map_err(|error| from_model("拍号校验", &error))?;
                }
                let old_time_signature = project.time_signature_map.get(tick).copied();
                if old_time_signature.is_none() && new_time_signature.is_none() {
                    return Err(fault_json!(entity_not_found, format!(
                            "工程的 `time_signature_map` 里 tick {tick} 没有拍号映射点, 没有东西可以删除"
                        ), "reason": "timeSignaturePointNotFound",
                            "tick": tick,
                            "hint": "query yeban_query_project `time_signature_map` for existing points; pass \"N/D\" or {\"numerator\":N,\"denominator\":D} to add, or null to delete",));
                }
                Op::SetTimeSignaturePoint {
                    tick: *tick,
                    old_time_signature,
                    new_time_signature: *new_time_signature,
                }
            }
            NoteOp::SetTransportConfig {
                new_config,
                metronome_volume,
            } => Op::SetTransportConfig {
                old_config: project.transport,
                new_config: TransportConfig {
                    metronome_volume: metronome_volume
                        .unwrap_or(project.transport.metronome_volume),
                    punch_in_tick: project.transport.punch_in_tick,
                    punch_out_tick: project.transport.punch_out_tick,
                    cycle_start_tick: project.transport.cycle_start_tick,
                    cycle_end_tick: project.transport.cycle_end_tick,
                    // T-FIX-2020705：与区间同口径保留，不被载荷缺省静默关掉。
                    cycle_enabled: project.transport.cycle_enabled,
                    playhead_ticks: project.transport.playhead_ticks,
                    ..*new_config
                },
            },
            NoteOp::SetLane {
                edit,
                track_id: op_track_id,
            } => {
                let target_track_id = op_track_id.unwrap_or(*track_id);
                let target = edit.spec.target(target_track_id);
                let target_track = require_track(
                    &project,
                    target_track_id,
                    "trackNotFound",
                    "没有这条音轨的自动化泳道",
                )?;
                let current = target_track.automation_lanes.get(&target).cloned();
                match edit.change {
                    LaneChange::Remove => {
                        let previous_lane = current.ok_or_else(|| {
                            fault_json!(entity_not_found, format!("这条自动化泳道不存在, 没有东西可以取走: {target:?}"), "lane": edit.spec.kind.as_str(),
                                    "reason": "automationLaneNotFound",)
                        })?;
                        Op::RemoveAutomationLane {
                            target,
                            previous_lane,
                        }
                    }
                    LaneChange::Set(patch) => {
                        let (old_lane, base) = match current {
                            Some(lane) => (Some(lane.clone()), lane),
                            None => (None, AutomationLane::implicit(target)),
                        };
                        Op::SetAutomationLane {
                            target,
                            old_lane,
                            new_lane: disclosed_lane_patch(&base, patch, edit.spec.kind.as_str()).0,
                        }
                    }
                }
            }
            NoteOp::RemovePoint {
                spec,
                address,
                track_id: op_track_id,
            } => {
                let target_track_id = op_track_id.unwrap_or(*track_id);
                let target = spec.target(target_track_id);
                // ISS-MYBTIK6O-87850E：按批内模拟后的工程解析，不按批前
                // 快照 —— 同批第二次删同一点须在这里命中与单条缺失点
                // 一致的 automationPointNotFound，而不是编译出第二条
                // 删除 op 后在模拟施加时退化成泛化 entityNotFound 并
                // 泄漏 EntityId(Ulid(decimal)) 调试模型。
                let lane = require_track(
                    &project,
                    target_track_id,
                    "trackNotFound",
                    "没有点可以取走",
                )?
                .automation_lanes
                .get(&target)
                .ok_or_else(|| {
                        fault_json!(entity_not_found, format!("这条自动化泳道不存在, 没有点可以取走: {}", spec.kind.as_str()), "lane": spec.kind.as_str(),
                                "reason": "automationLaneNotFound",)
                    })?;
                let point_id = match address {
                    PointAddress::Id(id) => *id,
                    PointAddress::Tick(tick) => unique_point_at(lane, *tick, spec.kind)?,
                };
                let previous_point = lane.points.get(&point_id).copied().ok_or_else(|| {
                    fault_json!(entity_not_found, format!(
                            "这条泳道上没有身份 {point_id} 的点 (取走必须指向一个**存在**的点)"
                        ), "lane": spec.kind.as_str(),
                            "pointId": point_id.to_canonical_string(),
                            "reason": "automationPointNotFound",)
                })?;
                Op::RemoveAutomationPoint {
                    target,
                    point_id,
                    previous_point,
                }
            }
            NoteOp::RemoveClip => Op::RemoveClip {
                clip_id: *clip_id,
                previous_clip: entry.expect("非音轨实体级必查片段池").clone(),
            },
            NoteOp::SetRoutingGain { edge_id, gain_db } => {
                let edge = project.routing_graph.edge(edge_id).ok_or_else(|| {
                    fault_json!(entity_not_found, format!("工程里没有身份 {edge_id} 的路由边, 没有增益可以写"), "edgeId": edge_id.to_canonical_string(),
                            "reason": "routingEdgeNotFound",
                            "hint": "路由边的身份由 `yeban_query_project` 的 \
                                     `routing_graph` 字段报出",)
                })?;
                if matches!(
                    edge.kind,
                    yeban_model::RoutingKind::TrackToBus | yeban_model::RoutingKind::BusToMaster
                ) {
                    return Err(fault_json!(invalid_param, format!(
                            "路由边 `{edge_id}` 是 {:?} 系统边，不支持 setRoutingGain 改写：该静态增益不会按预期进入渲染，且 tracks.mix 不显示",
                            edge.kind,
                        ), "reason": "systemRoutingEdgeGainUnsupported",
                            "edgeId": edge_id.to_canonical_string(),
                            "edgeKind": format!("{:?}", edge.kind),
                            "hint": "请改轨道推子/声像或使用 SendToAux 发送边增益；系统路由边增益目前只部分生效，拒绝假成功"));
                }
                Op::SetRoutingGain {
                    edge_id: *edge_id,
                    old_gain_db: edge.gain_db,
                    new_gain_db: *gain_db,
                }
            }
            NoteOp::ConnectRouting {
                edge_id,
                source_node,
                destination_node,
                kind,
                gain_db,
            } => {
                // ISS-MY6VTX2H-591BA6: reject Sidechain self-loop explicitly before graph mutation.
                if *kind == yeban_model::RoutingKind::Sidechain && source_node == destination_node {
                    return Err(fault_json!(
                        invalid_param,
                        format!("Sidechain 路由边不得自环: source == destination == {source_node}"),
                        "reason": "sidechainSelfLoop",
                        "edgeId": edge_id.to_canonical_string(),
                        "nodeId": source_node.to_canonical_string(),
                    ));
                }
                for endpoint in [*source_node, *destination_node] {
                    if !project.routing_graph.nodes.contains(&endpoint) {
                        return Err(fault_json!(entity_not_found, format!(
                                "工程的 routing_graph.nodes 里没有身份 {endpoint} 的节点, \
                                 不能连边"
                            ), "nodeId": endpoint.to_canonical_string(),
                                "reason": "routingNodeNotFound",
                                "hint": "连边之前两端都必须已经在 `nodes` 里 —— 先调 \
                                         `addRoutingNode` 把节点加进图（放在同批 `ops[]` \
                                         的更早位置**也算**，见 `ADR-0025` 的批内投影）; \
                                         节点身份由 `yeban_query_project` 的 \
                                         `routing_graph.nodes` 报出",));
                    }
                }
                reject_cross_namespace_collision(
                    &project,
                    Some(initial_project),
                    *edge_id,
                    "edgeId",
                    "routingEdge",
                    None,
                )?;
                if project.routing_graph.edges.contains_key(edge_id) {
                    return Err(
                        fault_json!(conflict, format!("工程的 routing_graph.edges 里已经有身份 {edge_id} 的边"), "edgeId": edge_id.to_canonical_string(),
                            "reason": "routingEdgeAlreadyExists",
                            "hint": "建边是**幂等拒绝**的 (模型 `ConnectRouting` 的前置条件\
                                     是 `edge.id` 不在 `edges` 里); 要改一条已有边的增益用 \
                                     `setRoutingGain`, 要取走它用 `disconnectRouting`",),
                    );
                }
                if let Some(existing) = project.routing_graph.find_edge(
                    *source_node,
                    *destination_node,
                    *kind,
                    None,
                    None,
                ) {
                    return Err(fault_json!(conflict, format!(
                            "工程的 routing_graph 里已经有 {} → {} 的 {:?} 边 (身份 {}), \
                             不能用新 edgeId {} 再连一条相同连接",
                            source_node, destination_node, kind, existing.id, edge_id
                        ), "edgeId": edge_id.to_canonical_string(),
                            "existingEdgeId": existing.id.to_canonical_string(),
                            "sourceNode": source_node.to_canonical_string(),
                            "destinationNode": destination_node.to_canonical_string(),
                            "edgeKind": format!("{kind:?}"),
                            "reason": "routingEdgeDuplicate",
                            "hint": "端点与 edgeKind 相同的边已经存在; 要改它的增益用 \
                                     `setRoutingGain`, 要取走它用 `disconnectRouting`; \
                                     需要另一条独立连接请改端点或 edgeKind",));
                }
                Op::ConnectRouting {
                    edge: RoutingEdge {
                        id: *edge_id,
                        source_node: *source_node,
                        destination_node: *destination_node,
                        kind: *kind,
                        gain_db: *gain_db,
                        source_lane: None,
                        dest_lane: None,
                    },
                }
            }
            NoteOp::DisconnectRouting { edge_id } => {
                let previous_edge =
                    project
                        .routing_graph
                        .edge(edge_id)
                        .copied()
                        .ok_or_else(|| {
                            fault_json!(entity_not_found, format!("工程里没有身份 {edge_id} 的路由边, 没有边可以断开"), "edgeId": edge_id.to_canonical_string(),
                                    "reason": "routingEdgeNotFound",
                                    "hint": "路由边的身份由 `yeban_query_project` 的 \
                                             `routing_graph` 字段报出",)
                        })?;
                Op::DisconnectRouting {
                    edge_id: *edge_id,
                    previous_edge,
                }
            }
            NoteOp::AddTrack {
                track,
                derived_id_from_batch,
            } => {
                let mut track = track.clone();
                reject_master_name_alias(&project, &track.name, None)?;
                if let Some(_batch_index) = derived_id_from_batch {
                    // Use a fresh random EntityId when trackId is omitted so deleting and
                    // recreating a track with the same name never resurrects an old trackId
                    // (which would let stale pending proposals target the new track).
                    track.id = EntityId::new();
                    while project.tracks.contains_key(&track.id) {
                        track.id = EntityId::new();
                    }
                }
                reject_cross_namespace_collision(
                    &project,
                    Some(initial_project),
                    track.id,
                    "trackId",
                    "track",
                    None,
                )?;
                if project.tracks.contains_key(&track.id) {
                    return Err(
                        fault_json!(conflict, format!("工程的 tracks 里已经有身份 {} 的音轨", track.id), "trackId": track.id.to_canonical_string(),
                            "reason": "trackAlreadyExists",
                            "hint": "新建音轨是**幂等拒绝**的 (模型 `AddTrack` 的前置条件\
                                     是身份不在 `tracks` 里); 已有的音轨身份由 \
                                     `yeban_query_project` 的 `tracks` 报出。若你想改一条\
                                     已有音轨, 用 `setParam` (音量/声相) / `setTrackMute` / \
                                     `setTrackSolo` / `setTrackName` / `setTrackColor` / \
                                     `setTrackSampler`; 若想**再建一条新轨**, 省略 \
                                     `ops[i].trackId` 让服务端确定性派生, 或换一个未被占用的 \
                                     26 字符 ULID",),
                    );
                }
                let add_index = Some(project.display_track_ids().len());
                let master_id = project.master_bus_track_id;
                let routing_kind = match track.kind {
                    TrackKind::Midi | TrackKind::Audio => Some(RoutingKind::TrackToBus),
                    TrackKind::AuxReturn => Some(RoutingKind::BusToMaster),
                    TrackKind::Master => None,
                };
                let wiring_kind = routing_kind.filter(|_| project.tracks.contains_key(&master_id));
                if wiring_kind.is_some() && !project.routing_graph.nodes.contains(&track.id) {
                    auto_wired_add_track_nodes.push(track.id);
                }
                match wiring_kind {
                    None => Op::AddTrack {
                        track: track.clone(),
                        index: add_index,
                    },
                    Some(kind) => {
                        let mut batch: Vec<Op> = vec![Op::AddTrack {
                            track: track.clone(),
                            index: add_index,
                        }];
                        if !project.routing_graph.nodes.contains(&track.id) {
                            batch.push(Op::AddRoutingNode { node: track.id });
                        }
                        if !project.routing_graph.nodes.contains(&master_id) {
                            batch.push(Op::AddRoutingNode { node: master_id });
                        }
                        let edge_id = deterministic_id(&format!(
                            "add-track-route:{}:{}",
                            track.id.to_canonical_string(),
                            master_id.to_canonical_string()
                        ));
                        let edge_exists = project.routing_graph.has_edge(track.id, master_id, kind)
                            || project.routing_graph.edges.contains_key(&edge_id);
                        if !edge_exists {
                            batch.push(Op::ConnectRouting {
                                edge: RoutingEdge {
                                    id: edge_id,
                                    source_node: track.id,
                                    destination_node: master_id,
                                    kind,
                                    gain_db: None,
                                    source_lane: None,
                                    dest_lane: None,
                                },
                            });
                        }
                        if batch.len() == 1 {
                            Op::AddTrack {
                                track: track.clone(),
                                index: add_index,
                            }
                        } else {
                            Op::Batch {
                                description: format!(
                                    "addTrack {}（含路由接线）",
                                    track.id.to_canonical_string()
                                ),
                                ops: batch,
                            }
                        }
                    }
                }
            }
            NoteOp::DuplicateTrack {
                track_id: source_track_id,
                new_track_id,
                name,
            } => compile_duplicate_track(
                &project,
                initial_project,
                *source_track_id,
                *new_track_id,
                name.as_deref(),
            )?,
            NoteOp::AddRoutingNode { node_id } => {
                if !project.tracks.contains_key(node_id) {
                    // ISS-MXSOYUG7-FAE904 / ISS-MY7GZHU0-467B45: refuse dangling routing nodes with no backing track.
                    return Err(fault_json!(
                        entity_not_found,
                        format!("工程 tracks 里没有身份 {node_id} 的音轨，不能为不存在的音轨创建路由节点"),
                        "nodeId": node_id.to_canonical_string(),
                        "reason": "routingNodeTrackNotFound",
                        "hint": "addRoutingNode 必须指向工程中已存在的 trackId（含同批更早的 addTrack）；请先创建音轨或核对 yeban_query_project 的 tracks[]",
                    ));
                }
                if project.routing_graph.nodes.contains(node_id) {
                    let auto_wired = auto_wired_add_track_nodes.contains(node_id);
                    let hint = if auto_wired {
                        "同批更早的 `addTrack` 已自动把这条轨加入 `routing_graph.nodes`\
                         并连到主总线；请**去掉重复的 `addRoutingNode`**（不要重复补接线）。\
                         若确实要单独建节点, 不要在同批同时对该轨用 `addTrack`"
                    } else {
                        "新建节点是**幂等拒绝**的 (模型 `AddRoutingNode` 的前置\
                         条件是身份不在 `nodes` 里); 节点身份由 \
                         `yeban_query_project` 的 `routing_graph.nodes` 报出。\
                         若你以为它是一条还没进图的音轨, 请先确认 `tracks` 里\
                         确实有它 —— 模型**不**要求节点对应真实音轨"
                    };
                    return Err(
                        fault_json!(conflict, format!("工程的 routing_graph.nodes 里已经有身份 {node_id} 的节点"), "nodeId": node_id.to_canonical_string(),
                            "reason": "routingNodeAlreadyExists",
                            "hint": hint,),
                    );
                }
                Op::AddRoutingNode { node: *node_id }
            }
            NoteOp::RemoveRoutingNode { node_id } => {
                if !project.routing_graph.nodes.contains(node_id) {
                    return Err(
                        fault_json!(entity_not_found, format!("工程的 routing_graph.nodes 里没有身份 {node_id} 的节点"), "nodeId": node_id.to_canonical_string(),
                            "reason": "routingNodeNotFound",
                            "hint": "节点的身份由 `yeban_query_project` 的 \
                                     `routing_graph.nodes` 数组报出",),
                    );
                }
                if *node_id == project.master_bus_track_id {
                    return Err(fault_json!(conflict, format!(
                            "身份 {node_id} 是工程的主总线, 模型要求主总线留在 \
                             routing_graph.nodes 里, 不能取走"
                        ), "nodeId": node_id.to_canonical_string(),
                            "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
                            "reason": "masterBusNodeCannotBeRemoved",
                            "hint": "主总线是唯一的声学出口 (`PdcPlan::compute` 以\
                                     「主总线在 nodes 里」为前置条件); 本形态只取走**非**\
                                     主总线节点, 并且在取走之前必须先断开引用它的每一条边",));
                }
                Op::RemoveRoutingNode { node: *node_id }
            }
            NoteOp::RemoveSection {
                section_id,
                section_name,
            } => {
                if section_name.is_some() {
                    return Err(Fault::invalid_param_msg("`removeSection.sectionName` 未在规划期解析（内部错误：名字未解析就进了编译）"
                            .to_owned(),
                    ));
                }
                let previous_section =
                    project.sections.get(section_id).cloned().ok_or_else(|| {
                        fault_json!(entity_not_found, format!("工程里没有身份 {section_id} 的曲式段落, 没有段落可以取走"), "sectionId": section_id.to_canonical_string(),
                                "reason": "sectionNotFound",
                                "hint": "段落的身份由 `yeban_query_project` 的 `entities[]` 里 \
                                         `kind == \"section\"` 的条目报出",)
                    })?;
                Op::RemoveSection {
                    section_id: *section_id,
                    previous_section,
                }
            }
            NoteOp::SetAsset { asset_hash, patch } => {
                if let Some(license) = &patch.license {
                    require_allowed_licence(license)?;
                }
                let current = project.assets.get(asset_hash).cloned().ok_or_else(|| {
                    fault_json!(entity_not_found, format!(
                            "工程的 assets 索引里没有身份 {} 的资产",
                            asset_hash.as_str()
                        ), "assetHash": asset_hash.as_str(),
                            "reason": "assetNotFound",
                            "hint": "资产身份由 `yeban_query_project` 的 `assets` 字段报出; \
                                     要**声明**一条新资产请用 `yeban_import_audio`",)
                })?;
                Op::SetAsset {
                    asset_hash: asset_hash.clone(),
                    old_asset: Some(current.clone()),
                    new_asset: patch.apply_to(&current),
                }
            }
            NoteOp::RemoveAsset { asset_hash } => {
                let current = project.assets.get(asset_hash).cloned().ok_or_else(|| {
                    fault_json!(entity_not_found, format!(
                            "工程的 assets 索引里没有身份 {} 的资产",
                            asset_hash.as_str()
                        ), "assetHash": asset_hash.as_str(),
                            "reason": "assetNotFound",
                            "hint": "资产身份由 `yeban_query_project` 的 `assets` 字段报出",)
                })?;
                let referencing: Vec<String> = project
                    .clip_pool
                    .values()
                    .filter(|entry| match &entry.content {
                        ClipContent::Audio { asset, .. } => asset == asset_hash,
                        ClipContent::Midi { .. } => false,
                    })
                    .map(|entry| entry.id.to_canonical_string())
                    .collect();
                if !referencing.is_empty() {
                    return Err(fault_json!(conflict, format!(
                            "资产 {} 还被 {} 条片段引用, 不能取走它的索引项",
                            asset_hash.as_str(),
                            referencing.len()
                        ), "assetHash": asset_hash.as_str(),
                            "reason": "assetInUse",
                            "clipCount": referencing.len(),
                            "clipIds": referencing,
                            "hint": "先取走引用它的片段 (`removeClip`), 再取走这条索引项                                      (与 `removeClip` 要求先取走摆放是同一条顺序纪律)",));
                }
                Op::RemoveAsset {
                    asset_hash: asset_hash.clone(),
                    previous_asset: current,
                }
            }
            NoteOp::RemoveScene { scene_id } => {
                let previous_scene = project.scenes.get(scene_id).cloned().ok_or_else(|| {
                    fault_json!(entity_not_found, format!("工程里没有身份 {scene_id} 的场景, 没有场景可以取走"), "sceneId": scene_id.to_canonical_string(),
                            "reason": "sceneNotFound",
                            "hint": "场景的身份由 `yeban_query_project` 的 `entities[]` 里 \
                                     `kind == \"scene\"` 的条目报出",)
                })?;
                Op::RemoveScene {
                    scene_id: *scene_id,
                    previous_scene,
                }
            }
            NoteOp::SetSection {
                section_id,
                create,
                patch,
            } => {
                let current = project.sections.get(section_id).cloned();
                if *create {
                    if current.is_some() {
                        let same_call =
                            holder_created_in_same_call(Some(initial_project), *section_id);
                        return Err(fault_json!(conflict, if same_call {
                                format!(
                                    "同一次调用里先前的操作已经创建了身份 {section_id} 的段落, \
                                     `{SECTION_CREATE_FIELD}: true` 不覆盖同批刚创建的段落"
                                )
                            } else {
                                format!(
                                    "工程里已经有身份 {section_id} 的段落, \
                                     `{SECTION_CREATE_FIELD}: true` 不覆盖既有段落"
                                )
                            }, "sectionId": section_id.to_canonical_string(),
                                "reason": "sectionAlreadyExists",
                                "holderOrigin": holder_origin_name(same_call),
                                "nextStep": {"action": "把该 op 改成不带 `create` 的更新，或换一个未占用的 `sectionId` 后重新提交；本次原样重放仍会被拒", "needsReplacement": true},
                                "hint": "把 `create` 去掉就是一次普通更新; \
                                         要新建请换一个 `sectionId`",));
                    }
                    reject_cross_namespace_collision(
                        &project,
                        Some(initial_project),
                        *section_id,
                        "sectionId",
                        "section",
                        None,
                    )?;
                } else if current.is_none() {
                    return Err(fault_json!(entity_not_found, format!(
                            "工程里没有身份 {section_id} 的段落, 没有段落可以更新 \
                             (新建请给 `{SECTION_CREATE_FIELD}: true`)"
                        ), "sectionId": section_id.to_canonical_string(),
                            "reason": "sectionNotFound",
                            "nextStep": {"action": "先用 yeban_query_project 查出真实 sectionId；要新建则改用新 id 并带 create:true 与 endTick，不要原样重放本次更新", "needsReplacement": true},
                            "hint": "段落的身份由 `yeban_query_project` 的 `sections` \
                                     字段报出",));
                }
                if *create && patch.end_tick.is_none() {
                    return Err(fault_json!(invalid_param,
                        "新建段落（section.create: true）缺少必填的 section.endTick（须大于 section.startTick；startTick 省略时为 0）",
                        "reason": "sectionEndTickRequiredWhenCreating",
                        "missing": format!("{SECTION_PAYLOAD_FIELD}.{SECTION_END_FIELD}"),
                        "field": format!("{SECTION_PAYLOAD_FIELD}.{SECTION_END_FIELD}"),
                        "nextStep": {"action": "在 ops[].section 补上 endTick（非负整数且 > startTick；startTick 省略按 0）后重试；不要原样重放缺 endTick 的调用", "needsReplacement": true},
                        "hint": "给 section.endTick（非负整数且 > startTick）；省略 startTick 时按 0 处理"));
                }
                let base = current.clone().unwrap_or(SectionV3 {
                    id: *section_id,
                    name: String::new(),
                    start_tick: 0,
                    end_tick: 0,
                    color: None,
                });
                let new_section = patch.apply_to(&base);
                if !new_section.name.is_empty() && new_section.name.trim().is_empty() {
                    return Err(fault_json!(
                        invalid_param,
                        "section.name must not be whitespace-only",
                        "reason": "sectionNameBlank",
                        "field": format!("{SECTION_PAYLOAD_FIELD}.name"),
                    ));
                }
                if let Some(other) = project
                    .sections
                    .values()
                    .find(|s| s.id != new_section.id && s.start_tick == new_section.start_tick)
                {
                    return Err(fault_json!(
                        conflict,
                        format!(
                            "another section `{}` ({}) already starts at tick {}",
                            other.name, other.id, new_section.start_tick
                        ),
                        "reason": "sectionStartTickConflict",
                        "startTick": new_section.start_tick,
                        "existingSectionId": other.id.to_canonical_string(),
                        "nextStep": {"action": "改 startTick 避开已有段落的起点（或更新已有段落而不是新建），再重试；不要原样重放冲突区间", "needsReplacement": true},
                    ));
                }
                if new_section.end_tick <= new_section.start_tick {
                    return Err(fault_json!(
                        invalid_param,
                        format!(
                            "section.endTick ({}) must be strictly greater than section.startTick ({})",
                            new_section.end_tick, new_section.start_tick
                        ),
                        "reason": "sectionRangeInvalid",
                        "field": format!("{SECTION_PAYLOAD_FIELD}.{SECTION_END_FIELD}"),
                        "startTick": new_section.start_tick,
                        "endTick": new_section.end_tick,
                        "nextStep": {"action": "把 endTick 改为严格大于 startTick 的整数后重试；不要原样重放非法区间", "needsReplacement": true},
                    ));
                }
                if let Some(other) = project.sections.values().find(|s| {
                    s.id != new_section.id
                        && s.start_tick < new_section.end_tick
                        && new_section.start_tick < s.end_tick
                }) {
                    return Err(fault_json!(
                        conflict,
                        format!(
                            "section `{}` [{}..{}) overlaps existing section `{}` ({}) [{}..{})；段落区间不得重叠或嵌套",
                            new_section.name,
                            new_section.start_tick,
                            new_section.end_tick,
                            other.name,
                            other.id,
                            other.start_tick,
                            other.end_tick
                        ),
                        "reason": "sectionOverlap",
                        "startTick": new_section.start_tick,
                        "endTick": new_section.end_tick,
                        "existingSectionId": other.id.to_canonical_string(),
                        "existingStartTick": other.start_tick,
                        "existingEndTick": other.end_tick,
                        "nextStep": {"action": "调整本段 [startTick, endTick) 避开已有段落区间（不得重叠或嵌套）后重试；不要原样重放重叠请求", "needsReplacement": true},
                    ));
                }
                Op::SetSection {
                    section_id: *section_id,
                    old_section: current,
                    new_section,
                }
            }
            NoteOp::SetScene {
                scene_id,
                create,
                patch,
            } => {
                let current = project.scenes.get(scene_id).cloned();
                if *create {
                    if current.is_some() {
                        return Err(fault_json!(conflict, format!(
                                "工程里已经有身份 {scene_id} 的场景, `{SCENE_CREATE_FIELD}: true` \
                                 不覆盖既有场景"
                            ), "sceneId": scene_id.to_canonical_string(),
                                "reason": "sceneAlreadyExists",
                                "nextStep": {"action": "把该 op 改成不带 `create` 的更新，或换一个未占用的 `sceneId` 后重新提交；不要原样重放", "needsReplacement": true},
                                "hint": "把 `create` 去掉就是一次普通更新; 要新建请换一个 `sceneId`",));
                    }
                    reject_cross_namespace_collision(
                        &project,
                        Some(initial_project),
                        *scene_id,
                        "sceneId",
                        "scene",
                        None,
                    )?;
                } else if current.is_none() {
                    return Err(fault_json!(entity_not_found, format!(
                            "工程里没有身份 {scene_id} 的场景, 没有场景可以更新 \
                             (新建请给 `{SCENE_CREATE_FIELD}: true`)"
                        ), "sceneId": scene_id.to_canonical_string(),
                            "reason": "sceneNotFound",
                            "nextStep": {"action": "先用 yeban_query_project 查出真实 sceneId；要新建则改用新 id 并带 create:true，不要原样重放本次更新", "needsReplacement": true},
                            "hint": "场景的身份由 `yeban_query_project` 的 `entities[]` 里 \
                                     `kind == \"scene\"` 的条目报出",));
                }
                let base = current.clone().unwrap_or(SceneV3 {
                    id: *scene_id,
                    name: String::new(),
                    tempo: None,
                    color: None,
                    slots: Default::default(),
                });
                Op::SetScene {
                    scene_id: *scene_id,
                    old_scene: current,
                    new_scene: patch.apply_to(&base),
                }
            }
            NoteOp::RemoveTrack { track_id: target } => {
                let current = project.tracks.get(target);
                if let Some(master) = current
                    && is_master_bus_track(&project, *target, master)
                {
                    return Err(fault_json!(conflict, format!(
                            "身份 {target} 是工程的主总线 (名字 `{}`), 模型要求主总线留在 \
                             `tracks` 里, 不能取走",
                            master.name
                        ), "trackId": target.to_canonical_string(),
                            "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
                            "reason": "masterBusTrackCannotBeRemoved",
                            "hint": "主总线是唯一的声学出口 (`PdcPlan::compute` 以\
                                     「主总线在 tracks 里且 kind == Master」为前置条件); \
                                     本形态只取走**非**主总线音轨",));
                }
                let previous_track = current.cloned().ok_or_else(|| {
                    fault_json!(entity_not_found, format!("工程里没有身份 {target} 的音轨, 没有音轨可以取走"), "trackId": target.to_canonical_string(),
                            "reason": "trackNotFound",
                            "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出",)
                })?;
                let previous_index = project
                    .display_track_ids()
                    .iter()
                    .position(|id| id == target);
                let (previous_routing_node, previous_routing_edges) =
                    project.routing_removal_snapshot(target);
                Op::RemoveTrack {
                    track_id: *target,
                    previous_track,
                    previous_index,
                    previous_routing_node,
                    previous_routing_edges,
                    // T-FIX-2017657：子轨改挂祖父级，清单随载荷供撤销还原。
                    previous_child_track_ids: project.child_track_ids(target),
                    previous_cues: project.placement_cues_on_track(target),
                    // ISS-MYA7PGBE-165754：存活轨 SendGain 泳道随删轨级联。
                    previous_send_gain_lanes: project
                        .send_gain_lanes_orphaned_by_track_removal(target),
                }
            }
            NoteOp::InsertDevice {
                track_id: op_track_id,
                slot_index,
                device,
                derive_device_id_from_batch,
            } => {
                let target = op_track_id.unwrap_or(*track_id);
                let mut device = device.clone();
                let track = require_track(
                    &project,
                    target,
                    "deviceTrackNotFound",
                    "没有设备链可以插入",
                )?;
                let resolved = slot_index.unwrap_or(track.devices.len());
                if resolved > track.devices.len() {
                    return Err(fault_json!(out_of_range, format!(
                            "`{DEVICE_SLOT_FIELD}` 越界: {resolved} 不在 0..={} (链长)",
                            track.devices.len()
                        ), "field": DEVICE_SLOT_FIELD,
                            "reason": "deviceSlotOutOfRange",
                            "value": resolved,
                            "len": track.devices.len(),
                            "hint": "缺省 (不给 `slotIndex`) 就等于追加到链尾 (= len)",));
                }
                if let Some(batch_index) = derive_device_id_from_batch {
                    device.id = derived_device_id(
                        &target,
                        &device.name,
                        &device.kind,
                        device.bypassed,
                        device.latency_samples,
                        &device.params,
                        *batch_index,
                        0,
                    );
                    let taken: Vec<EntityId> = track.devices.iter().map(|item| item.id).collect();
                    let mut salt = 0_u64;
                    while taken.contains(&device.id) {
                        salt = salt.checked_add(1).ok_or_else(|| {
                            Fault::invalid_param_msg(
                                "确定性设备身份重派次数耗尽，拒绝插入".to_owned(),
                            )
                        })?;
                        device.id = derived_device_id(
                            &target,
                            &device.name,
                            &device.kind,
                            device.bypassed,
                            device.latency_samples,
                            &device.params,
                            *batch_index,
                            salt,
                        );
                    }
                }
                reject_cross_namespace_collision(
                    &project,
                    Some(initial_project),
                    device.id,
                    "deviceId",
                    "device",
                    None,
                )?;
                if let Some(existing) = track.devices.iter().position(|it| it.id == device.id) {
                    return Err(fault_json!(conflict, format!(
                            "音轨 {target} 的第 {existing} 槽已经有身份 {} 的设备",
                            device.id
                        ), "trackId": target.to_canonical_string(),
                            "deviceId": device.id.to_canonical_string(),
                            "existingSlotIndex": existing,
                            "reason": "deviceIdAlreadyInTrack",
                            "hint": "⭐ `setParam` 现在可以写目标 `DeviceParam`: \
                                     `{\"kind\":\"setParam\",\"lane\":\"DeviceParam\",\
                                     \"slotIndex\":<槽位>,\"paramIndex\":<参数下标>,\"value\":<数字>}`; \
                                     要改现有设备的静态参数就用它, ⛔ 不必先 `removeDevice` 再重插; \
                                     想**换一台设备**才需要先 `removeDevice`(那会丢掉整台设备的其它参数)",));
                }
                device.validate().map_err(|error| {
                    fault_json!(invalid_param, format!("设备定义不合法: {error}"), "reason": "invalidDeviceDefinition",
                            "deviceId": device.id.to_canonical_string(),)
                })?;
                Op::InsertDevice {
                    track_id: target,
                    slot_index: resolved,
                    device: device.clone(),
                }
            }
            NoteOp::RemoveDevice {
                track_id: op_track_id,
                device_id,
            } => {
                let target = op_track_id.unwrap_or(*track_id);
                let track = require_track(
                    &project,
                    target,
                    "deviceTrackNotFound",
                    "没有设备链可以取走",
                )?;
                let (slot_index, previous_device) = track
                    .devices
                    .iter()
                    .enumerate()
                    .find(|(_slot, device)| device.id == *device_id)
                    .map(|(slot, device)| (slot, device.clone()))
                    .ok_or_else(|| {
                        fault_json!(entity_not_found, format!("音轨 {target} 的设备链里没有身份 {device_id} 的设备"), "trackId": target.to_canonical_string(),
                                "deviceId": device_id.to_canonical_string(),
                                "reason": "deviceNotFound",
                                "hint": "`yeban_query_project` 的 \
                                         `project.tracks.<trackId>.devices[].id` 逐槽报出设备身份，数组下标即槽位",)
                    })?;
                Op::RemoveDevice {
                    track_id: target,
                    slot_index,
                    previous_device,
                }
            }
            NoteOp::MoveDevice {
                track_id: target,
                from_slot,
                to_slot,
            } => {
                // ISS-MY9V9TLX-C4F256: 槽位越界此前落到模型模拟才报，
                // 文案区间 off-by-one（0..=len）且无结构化修正建议。
                // 编译层按模拟工程预校验，给真实区间与钳位 nextStep。
                let track = require_track(
                    &project,
                    target,
                    "deviceTrackNotFound",
                    "没有设备链可以移动",
                )?;
                let len = track.devices.len();
                for (field, slot) in [("fromSlot", *from_slot), ("toSlot", *to_slot)] {
                    if slot >= len {
                        let max = len.saturating_sub(1);
                        return Err(fault_json!(out_of_range, format!(
                                "`moveDevice` 的 `{field}` 越界: 音轨 {target} 设备链共 {len} 台,                                  合法槽位 0..={max}, 实际收到 {slot}"
                            ), "field": field,
                            "reason": "slotOutOfRange",
                            "trackId": target.to_canonical_string(),
                            "received": slot,
                            "min": 0,
                            "max": max,
                            "deviceCount": len,
                            "nextStep": {"action": format!(
                                "把 `{field}` 改到 0..={max} 内（如钳到 {max}）后重试；不要原样重放越界槽位"
                            ), "needsReplacement": true},
                            "hint": "槽位下标见 `yeban_query_project` 的 `project.tracks.<trackId>.devices[]` 数组顺序",));
                    }
                }
                Op::MoveDevice {
                    track_id: *target,
                    from_slot: *from_slot,
                    to_slot: *to_slot,
                }
            }
            // 已在循环顶部展开为一组原子 op 并 `continue`，不会落到单 op 编译。
            NoteOp::InsertTime { .. } => unreachable!("insertTime handled as a multi-op batch"),
        };
        let Some(compiled_op) = filter_same_value_ops(compiled_op, &mut tracking.no_op_count)
        else {
            // T-FIX-2021190: remember which submitted op was dropped so
            // the title can count effective ops and the `noOp` warning
            // can name the dropped submitted index.
            tracking.no_op_op_indices.push(parent_idx);
            continue;
        };
        // Cascade-remove orphan automation lanes referencing a removed device slot or
        // disconnected routing edge in the same atomic batch so re-inserting at slot 0 or
        // reconnecting the edge never silently resurrects stale automation.
        let mut cascade_ops: Vec<Op> = Vec::new();
        match &compiled_op {
            Op::RemoveDevice {
                track_id: rm_track,
                slot_index: rm_slot,
                ..
            } => {
                if let Some(track) = project.tracks.get(rm_track) {
                    for (&lane_target, lane) in &track.automation_lanes {
                        if matches!(
                            lane_target,
                            yeban_model::project::AutomationTarget::DeviceParam {
                                track_id: t,
                                slot_index: s,
                                ..
                            } if t == *rm_track && s == *rm_slot
                        ) {
                            cascade_ops.push(Op::RemoveAutomationLane {
                                target: lane_target,
                                previous_lane: lane.clone(),
                            });
                        }
                    }
                }
                // ISS-MY9VI1DT-277F7B：删除目标轨最后一个启用的 key 消费设备时，
                // 同批断开指向该轨的 Sidechain 边（携带 previous_edge，撤销可还原），
                // 不在工程里留下悬空侧链边；回执 warnings 逐边披露。
                let removed_was_enabled_consumer = project
                    .tracks
                    .get(rm_track)
                    .and_then(|track| track.devices.get(*rm_slot))
                    .is_some_and(super::render::device_has_enabled_key_consumer);
                let remaining_enabled_consumer =
                    project.tracks.get(rm_track).is_some_and(|track| {
                        track.devices.iter().enumerate().any(|(slot, device)| {
                            slot != *rm_slot
                                && super::render::device_has_enabled_key_consumer(device)
                        })
                    });
                if removed_was_enabled_consumer && !remaining_enabled_consumer {
                    for edge in project.routing_graph.edges.values() {
                        if edge.kind == RoutingKind::Sidechain && edge.destination_node == *rm_track
                        {
                            cascade_ops.extend(disconnect_edge_cascade_ops(&project, edge.id));
                            cascade_ops.push(Op::DisconnectRouting {
                                edge_id: edge.id,
                                previous_edge: *edge,
                            });
                        }
                    }
                }
                // 修复 ISS-MXW3S34X-2B74EE：删除被宏映射的设备时级联清理悬空映射并前移后续槽位。
                for (macro_track_id, macro_track) in &project.tracks {
                    for (macro_index, mp) in macro_track.macros.iter().enumerate() {
                        let mut changed = false;
                        let mut new_mappings = Vec::with_capacity(mp.mappings.len());
                        for mapping in &mp.mappings {
                            match mapping.target {
                                yeban_model::project::AutomationTarget::DeviceParam {
                                    track_id: t,
                                    slot_index: s,
                                    param_index,
                                } if t == *rm_track => {
                                    if s == *rm_slot {
                                        changed = true;
                                        continue;
                                    }
                                    let next_slot = if s > *rm_slot {
                                        changed = true;
                                        s - 1
                                    } else {
                                        s
                                    };
                                    new_mappings.push(yeban_model::project::MacroMapping {
                                        target:
                                            yeban_model::project::AutomationTarget::DeviceParam {
                                                track_id: t,
                                                slot_index: next_slot,
                                                param_index,
                                            },
                                        depth: mapping.depth,
                                    });
                                }
                                _ => new_mappings.push(*mapping),
                            }
                        }
                        if changed {
                            cascade_ops.push(Op::SetMacroMappings {
                                track_id: *macro_track_id,
                                macro_index,
                                old_mappings: mp.mappings.clone(),
                                new_mappings,
                            });
                        }
                    }
                }
            }
            Op::MoveDevice {
                track_id: mv_track,
                from_slot,
                to_slot,
            } if from_slot != to_slot => {
                // 修复 ISS-MXW3S1OM-3FF039：移动设备后同步重映射所有指向该轨槽位的宏目标。
                for (macro_track_id, macro_track) in &project.tracks {
                    for (macro_index, mp) in macro_track.macros.iter().enumerate() {
                        let mut changed = false;
                        let mut new_mappings = Vec::with_capacity(mp.mappings.len());
                        for mapping in &mp.mappings {
                            match mapping.target {
                                yeban_model::project::AutomationTarget::DeviceParam {
                                    track_id: t,
                                    slot_index: s,
                                    param_index,
                                } if t == *mv_track => {
                                    let next_slot = if s == *from_slot {
                                        *to_slot
                                    } else if *from_slot < s && s <= *to_slot {
                                        s - 1
                                    } else if *to_slot <= s && s < *from_slot {
                                        s + 1
                                    } else {
                                        s
                                    };
                                    if next_slot != s {
                                        changed = true;
                                    }
                                    new_mappings.push(yeban_model::project::MacroMapping {
                                        target:
                                            yeban_model::project::AutomationTarget::DeviceParam {
                                                track_id: t,
                                                slot_index: next_slot,
                                                param_index,
                                            },
                                        depth: mapping.depth,
                                    });
                                }
                                _ => new_mappings.push(*mapping),
                            }
                        }
                        if changed {
                            cascade_ops.push(Op::SetMacroMappings {
                                track_id: *macro_track_id,
                                macro_index,
                                old_mappings: mp.mappings.clone(),
                                new_mappings,
                            });
                        }
                    }
                }
            }
            Op::DisconnectRouting {
                edge_id: rm_edge, ..
            } => {
                cascade_ops.extend(disconnect_edge_cascade_ops(&project, *rm_edge));
            }
            Op::RemoveTrack {
                track_id: rm_track, ..
            } => {
                // 删除音轨会移除其 incident 路由边；模型同事务删除存活轨上的
                // SendGain 泳道，这里共用宏映射清理 helper 同步移除悬空映射。
                let removed_edges = project
                    .routing_graph
                    .edges
                    .values()
                    .filter(|edge| {
                        edge.source_node == *rm_track || edge.destination_node == *rm_track
                    })
                    .map(|edge| edge.id)
                    .collect::<std::collections::BTreeSet<_>>();
                cascade_ops.extend(send_gain_macro_mapping_cascade_ops(
                    &project,
                    &removed_edges,
                ));
            }
            Op::SetTrackMute {
                track_id: target_id,
                new_mute: new_val,
                ..
            } if project
                .tracks
                .values()
                .any(|child| child.folder_id == Some(*target_id)) =>
            {
                let mut targets = vec![*target_id];
                let mut cursor = 0;
                while cursor < targets.len() {
                    let parent = targets[cursor];
                    for (child_id, child) in &project.tracks {
                        if *child_id != project.master_bus_track_id
                            && child.folder_id == Some(parent)
                            && !targets.contains(child_id)
                        {
                            targets.push(*child_id);
                        }
                    }
                    cursor += 1;
                }
                for &desc_id in &targets[1..] {
                    if let Some(desc) = project.tracks.get(&desc_id)
                        && desc.mute != *new_val
                    {
                        cascade_ops.push(TrackFlag::Mute.compile(desc_id, desc.mute, *new_val));
                    }
                }
            }
            Op::SetTrackSolo {
                track_id: target_id,
                new_solo: new_val,
                ..
            } if project
                .tracks
                .values()
                .any(|child| child.folder_id == Some(*target_id)) =>
            {
                let mut targets = vec![*target_id];
                let mut cursor = 0;
                while cursor < targets.len() {
                    let parent = targets[cursor];
                    for (child_id, child) in &project.tracks {
                        if *child_id != project.master_bus_track_id
                            && child.folder_id == Some(parent)
                            && !targets.contains(child_id)
                        {
                            targets.push(*child_id);
                        }
                    }
                    cursor += 1;
                }
                for &desc_id in &targets[1..] {
                    if let Some(desc) = project.tracks.get(&desc_id)
                        && desc.solo != *new_val
                    {
                        cascade_ops.push(TrackFlag::Solo.compile(desc_id, desc.solo, *new_val));
                    }
                }
            }
            _ => {}
        }
        // ISS-MYAE5ZCD-F0B123: the user-requested op must be validated before
        // its internal cascade (e.g. frozen removeDevice must name RemoveDevice,
        // not the macro-remap SetMacroMappings cascade).
        if !cascade_ops.is_empty()
            && let Err(error) = compiled_op.precheck(&project)
        {
            return Err(sim_failure_fault(&error, parent_idx, origin.as_ref()));
        }
        for cascade in cascade_ops {
            if let Err(error) = cascade.apply(&mut project) {
                return Err(sim_failure_fault(&error, parent_idx, origin.as_ref()));
            }
            compiled.push(cascade);
        }
        if let Err(error) = compiled_op.apply(&mut project) {
            return Err(sim_failure_fault(&error, parent_idx, origin.as_ref()));
        }
        compiled.push(compiled_op);
    }
    Ok((
        compiled,
        Some(project),
        std::mem::take(&mut tracking.no_op_op_indices),
    ))
}

/// 从各轨宏映射中移除指向指定路由边集合的 `SendGain` 目标；回执用
/// `SetMacroMappings` 载荷保留旧映射供撤销/重做还原。
fn send_gain_macro_mapping_cascade_ops(
    project: &YebanProjectV1,
    removed_edges: &std::collections::BTreeSet<EntityId>,
) -> Vec<Op> {
    let mut ops = Vec::new();
    if removed_edges.is_empty() {
        return ops;
    }
    for (macro_track_id, macro_track) in &project.tracks {
        for (macro_index, mp) in macro_track.macros.iter().enumerate() {
            let mut changed = false;
            let new_mappings = mp
                .mappings
                .iter()
                .filter(|mapping| {
                    let drop = matches!(
                        mapping.target,
                        yeban_model::project::AutomationTarget::SendGain { edge_id, .. }
                            if removed_edges.contains(&edge_id)
                    );
                    if drop {
                        changed = true;
                    }
                    !drop
                })
                .copied()
                .collect::<Vec<_>>();
            if changed {
                ops.push(Op::SetMacroMappings {
                    track_id: *macro_track_id,
                    macro_index,
                    old_mappings: mp.mappings.clone(),
                    new_mappings,
                });
            }
        }
    }
    ops
}

/// 断开路由边时连带清理指向该边的 `SendGain` 自动化泳道与宏映射（同一份规则
/// 供显式 disconnectRouting 与 removeDevice 级联断侧链边共用）。
fn disconnect_edge_cascade_ops(project: &YebanProjectV1, edge_id: EntityId) -> Vec<Op> {
    let mut ops = Vec::new();
    for track in project.tracks.values() {
        for (&lane_target, lane) in &track.automation_lanes {
            if matches!(
                lane_target,
                yeban_model::project::AutomationTarget::SendGain { edge_id: e, .. }
                    if e == edge_id
            ) {
                ops.push(Op::RemoveAutomationLane {
                    target: lane_target,
                    previous_lane: lane.clone(),
                });
            }
        }
    }
    let mut edges = std::collections::BTreeSet::new();
    edges.insert(edge_id);
    ops.extend(send_gain_macro_mapping_cascade_ops(project, &edges));
    ops
}

/// 文档里**恰好一个**落在 `tick` 上的点，返回它的身份（[`PointAddress::Tick`] 的解析）。
fn unique_point_at(lane: &AutomationLane, tick: u64, kind: LaneKind) -> Result<EntityId, Fault> {
    let candidates: Vec<EntityId> = lane
        .points
        .values()
        .filter(|point| point.tick == tick)
        .map(|point| point.id)
        .collect();
    match candidates.as_slice() {
        [only] => Ok(*only),
        [] => Err(
            fault_json!(entity_not_found, format!("这条泳道上没有落在 tick {tick} 上的点"), "lane": kind.as_str(),
                "tick": tick,
                "reason": "automationPointNotFound",),
        ),
        many => Err(fault_json!(invalid_param, format!(
                "这条泳道上有 {} 个点落在 tick {tick} 上, `tick` 不足以指名一个点 \
                 (请改用 `{REMOVE_POINT_ID_FIELD}`)",
                many.len()
            ), "lane": kind.as_str(),
                "tick": tick,
                "reason": "automationTickAmbiguous",
                "candidatePointIds": many
                    .iter()
                    .map(EntityId::to_canonical_string)
                    .collect::<Vec<_>>(),)),
    }
}

/// `setAutomationLane` 一次改写的属性位掩码：bit0 readEnabled、
/// bit1 writeMode、bit2 domain；`remove: true` 视作触及全部属性。
fn lane_write_keys(change: LaneChange) -> u8 {
    match change {
        LaneChange::Remove => 0b111,
        LaneChange::Set(patch) => {
            u8::from(patch.read_enabled.is_some())
                | (u8::from(patch.write_mode.is_some()) << 1)
                | (u8::from(patch.domain.is_some()) << 2)
        }
    }
}

fn lane_key_names(keys: u8) -> Vec<&'static str> {
    let mut names = Vec::new();
    if keys & 1 != 0 {
        names.push("readEnabled");
    }
    if keys & 2 != 0 {
        names.push("writeMode");
    }
    if keys & 4 != 0 {
        names.push("domain");
    }
    names
}

/// 拒绝"同一次调用里同一条泳道的同一属性被写了两次"。互补属性（如一条
/// 写 `readEnabled`、另一条写 `writeMode`）按批内顺序合并生效，不再误报
/// `duplicateLaneTarget`（ISS-MY7IVQ3E-D2871B）；重叠属性或 `remove` 与
/// 其它改写同批仍响亮拒绝。
pub fn reject_duplicate_lane_targets(track_id: &EntityId, ops: &[NoteOp]) -> Result<(), Fault> {
    let mut seen: Vec<(AutomationTarget, u8)> = Vec::new();
    for op in ops {
        let NoteOp::SetLane {
            edit,
            track_id: op_track_id,
        } = op
        else {
            continue;
        };
        let target = edit.spec.target(op_track_id.unwrap_or(*track_id));
        let keys = lane_write_keys(edit.change);
        if let Some((_, seen_keys)) = seen
            .iter_mut()
            .find(|(seen_target, _)| *seen_target == target)
        {
            let overlap = *seen_keys & keys;
            if overlap != 0 {
                let attributes = lane_key_names(overlap);
                return Err(fault_json!(invalid_param, format!(
                        "同一次调用里同一条自动化泳道的同一属性被写了两次: {} ({})；                         互补属性可按顺序分条写，重叠属性请合并成一条",
                        edit.spec.kind.as_str(),
                        attributes.join("+")
                    ), "reason": "duplicateLaneTarget",
                        "lane": edit.spec.kind.as_str(),
                        "attributes": attributes,));
            }
            *seen_keys |= keys;
        } else {
            seen.push((target, keys));
        }
    }
    Ok(())
}

/// 同批重复/重叠目标写披露（`ISS-MY9UK5IV-9C2D0B`）：
/// 同一目标（轨开关、轨名、色标、延时/调律、采样器、设备旁通/名字/IR、
/// setParam 的静态音量/声相/设备参数）在同一次调用里被写多次时，绝对值
/// 写入批内按顺序施加只有最后一条生效（last-wins），前面的写入会被静默
/// 覆盖；但 setParam 的 `delta` 相对增量是逐条读当前值顺序累加的，后续
/// delta 会叠加在前一条结果之上，并非 last-wins（`ISS-MYC0UCF9-E05264`）。
/// 这里统一产出有界 warning 点名首次/后续 op 下标、目标与实际语义
/// （`semantics`），不改变既有施加语义，也不抢占后续编译阶段更具体的
/// 逐 op 校验错误。
pub fn duplicate_target_write_warnings(
    project: &YebanProjectV1,
    envelope_track_id: &EntityId,
    ops: &[NoteOp],
) -> Vec<Value> {
    const MAX_DUPLICATE_WARNING_TARGETS: usize = 8;
    struct DuplicateTarget {
        kind: &'static str,
        target: String,
        first_op_index: usize,
        op_index: usize,
        duplicate_count: usize,
        /// 后续 op 中含 setParam delta：逐条顺序累加而非 last-wins。
        accumulates: bool,
    }
    let mut seen: Vec<(String, usize)> = Vec::new();
    let mut duplicates: Vec<DuplicateTarget> = Vec::new();
    for (op_index, op) in ops.iter().enumerate() {
        let Some((kind, target)) = duplicate_write_target(project, envelope_track_id, op) else {
            continue;
        };
        if let Some((_, first_op_index)) = seen.iter().find(|(key, _)| *key == target) {
            let accumulates = matches!(op, NoteOp::SetParam { delta: true, .. });
            if let Some(existing) = duplicates.iter_mut().find(|item| item.target == target) {
                existing.duplicate_count = existing.duplicate_count.saturating_add(1);
                existing.accumulates |= accumulates;
            } else if duplicates.len() < MAX_DUPLICATE_WARNING_TARGETS {
                duplicates.push(DuplicateTarget {
                    kind,
                    target,
                    first_op_index: *first_op_index,
                    op_index,
                    duplicate_count: 1,
                    accumulates,
                });
            }
            continue;
        }
        seen.push((target, op_index));
    }
    duplicates
        .into_iter()
        .map(|item| {
            let (semantics, hint) = if item.accumulates {
                (
                    "sequentialAccumulation",
                    "同一批同一目标被多次写入，其中 delta 增量按顺序逐条累加在当前值上（不是覆盖）；请确认累加结果符合预期，或合并为一条",
                )
            } else {
                (
                    "lastWins",
                    "同一批同一目标被多次写入，只有最后一条生效（last-wins）；请合并为一条或拆批",
                )
            };
            serde_json::json!({
                "code": "duplicateOperationTarget",
                "severity": "warning",
                "blocking": false,
                "kind": item.kind,
                "target": item.target,
                "firstOpIndex": item.first_op_index,
                "opIndex": item.op_index,
                "duplicateCount": item.duplicate_count,
                "semantics": semantics,
                "hint": hint,
            })
        })
        .collect()
}

fn duplicate_write_target(
    project: &YebanProjectV1,
    envelope_track_id: &EntityId,
    op: &NoteOp,
) -> Option<(&'static str, String)> {
    let track_key = |track_id: &EntityId, slot: &str| format!("track:{track_id}:{slot}");
    match op {
        NoteOp::SetTrackFlag { track_id, flag, .. } => {
            let track = track_id.unwrap_or(*envelope_track_id);
            Some((
                flag.kind_name(),
                track_key(&track, &format!("flag:{}", flag.kind_name())),
            ))
        }
        NoteOp::SetTrackName { track_id, .. } => {
            Some((SET_TRACK_NAME_KIND, track_key(track_id, "name")))
        }
        NoteOp::SetTrackColor { track_id, .. } => {
            Some((SET_TRACK_COLOR_KIND, track_key(track_id, "color")))
        }
        NoteOp::SetTrackDelay { track_id, .. } => {
            let track = track_id.unwrap_or(*envelope_track_id);
            Some((SET_TRACK_DELAY_KIND, track_key(&track, "delay")))
        }
        NoteOp::SetTrackTune { track_id, .. } => {
            let track = track_id.unwrap_or(*envelope_track_id);
            Some((SET_TRACK_TUNE_KIND, track_key(&track, "tune")))
        }
        NoteOp::SetTrackSampler { track_id, .. } => {
            let track = track_id.unwrap_or(*envelope_track_id);
            Some((SET_TRACK_SAMPLER_KIND, track_key(&track, "sampler")))
        }
        NoteOp::SetDeviceBypassed {
            track_id,
            device_id,
            ..
        } => Some((
            SET_DEVICE_BYPASSED_KIND,
            format!("track:{track_id}:device:{device_id}:bypass"),
        )),
        NoteOp::SetDeviceName {
            track_id,
            device_id,
            ..
        } => Some((
            SET_DEVICE_NAME_KIND,
            format!("track:{track_id}:device:{device_id}:name"),
        )),
        NoteOp::SetDeviceIrAsset {
            track_id,
            device_id,
            ..
        } => Some((
            SET_DEVICE_IR_ASSET_KIND,
            format!("track:{track_id}:device:{device_id}:irAsset"),
        )),
        NoteOp::SetParam { track_id, lane, .. } => {
            let track = track_id.unwrap_or(*envelope_track_id);
            match lane {
                StaticLane::TrackVolume => {
                    Some((SET_PARAM_KIND, track_key(&track, "param:TrackVolume")))
                }
                StaticLane::TrackPan => Some((SET_PARAM_KIND, track_key(&track, "param:TrackPan"))),
                StaticLane::DeviceParam {
                    slot_index,
                    device_id,
                    param_index,
                    param_name,
                } => {
                    let (resolved, _, _) = resolve_set_param_device(
                        project,
                        track,
                        *slot_index,
                        *device_id,
                        *param_index,
                        param_name.as_deref(),
                    )
                    .ok()?;
                    let StaticLane::DeviceParam {
                        slot_index,
                        device_id,
                        param_index,
                        ..
                    } = resolved
                    else {
                        return None;
                    };
                    Some((
                        SET_PARAM_KIND,
                        format!(
                            "track:{track}:device:{}:slot:{}:param:{}",
                            device_id.map_or_else(String::new, |id| id.to_canonical_string()),
                            slot_index.unwrap_or(0),
                            param_index.unwrap_or(0)
                        ),
                    ))
                }
            }
        }
        NoteOp::Move { note_id, .. } => Some(("move", format!("note:{note_id}:move"))),
        NoteOp::Velocity { note_id, .. } => Some(("velocity", format!("note:{note_id}:velocity"))),
        NoteOp::SetClipName { clip_id, .. } => {
            Some((SET_CLIP_NAME_KIND, format!("clip:{clip_id}:name")))
        }
        NoteOp::SetClipGain { clip_id, .. } => {
            Some((SET_CLIP_GAIN_KIND, format!("clip:{clip_id}:gain")))
        }
        NoteOp::SetClipAudioExtras { clip_id, .. } => Some((
            SET_CLIP_AUDIO_EXTRAS_KIND,
            format!("clip:{clip_id}:audioExtras"),
        )),
        NoteOp::SetClipPlacementMuted {
            track_id,
            placement_id,
            ..
        } => Some((
            SET_CLIP_PLACEMENT_MUTED_KIND,
            format!("track:{track_id}:placement:{placement_id}:muted"),
        )),
        NoteOp::SetClipPlacementSolo {
            track_id,
            placement_id,
            ..
        } => Some((
            SET_CLIP_PLACEMENT_SOLO_KIND,
            format!("track:{track_id}:placement:{placement_id}:solo"),
        )),
        NoteOp::SetClipPlacementLoop {
            track_id,
            placement_id,
            ..
        } => Some((
            SET_CLIP_PLACEMENT_LOOP_KIND,
            format!("track:{track_id}:placement:{placement_id}:loop"),
        )),
        NoteOp::SetClipPlacementDuration {
            track_id,
            placement_id,
            ..
        } => Some((
            SET_CLIP_PLACEMENT_DURATION_KIND,
            format!("track:{track_id}:placement:{placement_id}:duration"),
        )),
        NoteOp::SetClipPlacementOffset {
            track_id,
            placement_id,
            ..
        } => Some((
            SET_CLIP_PLACEMENT_OFFSET_KIND,
            format!("track:{track_id}:placement:{placement_id}:offset"),
        )),
        NoteOp::SetSection { section_id, .. } => {
            Some((SET_SECTION_KIND, format!("section:{section_id}")))
        }
        NoteOp::SetTempoPoint { tick, .. } => {
            Some((SET_TEMPO_POINT_KIND, format!("tempoMap:tick:{tick}")))
        }
        NoteOp::SetTimeSignaturePoint { tick, .. } => Some((
            SET_TIME_SIGNATURE_POINT_KIND,
            format!("timeSignatureMap:tick:{tick}"),
        )),
        NoteOp::SetTitle { .. } => Some((SET_TITLE_KIND, "project:title".to_owned())),
        NoteOp::SetAuthor { .. } => Some((SET_AUTHOR_KIND, "project:author".to_owned())),
        NoteOp::SetLyrics { .. } => Some((SET_LYRICS_KIND, "project:lyrics".to_owned())),
        NoteOp::SetTempo { .. } => Some((SET_TEMPO_KIND, "project:tempo".to_owned())),
        NoteOp::SetTimeSignature { .. } => {
            Some((SET_TIME_SIGNATURE_KIND, "project:timeSignature".to_owned()))
        }
        NoteOp::SetKeySignature { .. } => {
            Some((SET_KEY_SIGNATURE_KIND, "project:keySignature".to_owned()))
        }
        NoteOp::SetTransportConfig { .. } => Some((
            SET_TRANSPORT_CONFIG_KIND,
            "project:transportConfig".to_owned(),
        )),
        _ => None,
    }
}

/// 拒绝**同一次调用里同一条摆放的淡入淡出被写两次**（`setClipPlacementFade`）。
///
/// 省略的一侧按调用前文档保留，同批两条各自读的是调用前文档，第二条的
/// 「保留」会把第一条刚写好的另一侧打回旧值。要求调用方合并成一条。
pub fn reject_duplicate_placement_fades(ops: &[NoteOp]) -> Result<(), Fault> {
    let mut seen: Vec<EntityId> = Vec::new();
    for op in ops {
        let NoteOp::SetClipPlacementFade { placement_id, .. } = op else {
            continue;
        };
        if seen.contains(placement_id) {
            return Err(fault_json!(invalid_param, format!(
                    "同一次调用里同一条摆放的淡入淡出被写了两次: {placement_id} \
                     (省略的一侧按调用前现值保留，后一条会把前一条写好的另一侧打回旧值；请合并为一条 setClipPlacementFade)"
                ), "reason": "duplicatePlacementFade",
                    "placementId": placement_id.to_canonical_string(),
                    "hint": "同一条摆放请合并为一条 `setClipPlacementFade`（只调一侧只给该侧键，另一侧自动保留；清除一侧显式给 null）",));
        }
        seen.push(*placement_id);
    }
    Ok(())
}

/// 同一次调用里同一条摆放的 cue 身份只许写一次（部分更新基于调用前快照）。
pub fn reject_duplicate_placement_cues(ops: &[NoteOp]) -> Result<(), Fault> {
    let mut seen: Vec<EntityId> = Vec::new();
    for op in ops {
        let NoteOp::SetClipPlacementCue { placement_id, .. } = op else {
            continue;
        };
        if seen.contains(placement_id) {
            return Err(fault_json!(invalid_param, format!(
                    "同一次调用里同一条摆放的 cue 被写了两次: {placement_id}；请合并为一条 setPlacementCue"
                ), "reason": "duplicatePlacementCue",
                    "placementId": placement_id.to_canonical_string(),
                    "hint": "同一条摆放请合并为一条 `setPlacementCue`（省略字段自动保留，清除文本显式给 null）",));
        }
        seen.push(*placement_id);
    }
    Ok(())
}

/// `setClipPlacementFade` 显式 `null` 实际清除了现值时的披露（T-FIX-2020352）：
/// 一条聚合 warning 点名被清除侧与计数，清除不再静默。本来就无淡化的一侧
/// 给 `null` 不算清除、不报。
pub fn clip_placement_fade_clear_warnings(project: &YebanProjectV1, ops: &[NoteOp]) -> Vec<Value> {
    let (mut fade_in_cleared, mut fade_out_cleared, mut placements) = (0usize, 0usize, 0usize);
    for op in ops {
        let NoteOp::SetClipPlacementFade {
            track_id,
            placement_id,
            new_fade_in_ticks,
            new_fade_out_ticks,
            ..
        } = op
        else {
            continue;
        };
        let Some(placement) = project
            .track(track_id)
            .ok()
            .and_then(|track| track.clips.get(placement_id))
        else {
            continue;
        };
        let cleared_in = *new_fade_in_ticks == Some(None) && placement.fade_in_ticks.is_some();
        let cleared_out = *new_fade_out_ticks == Some(None) && placement.fade_out_ticks.is_some();
        fade_in_cleared += usize::from(cleared_in);
        fade_out_cleared += usize::from(cleared_out);
        placements += usize::from(cleared_in || cleared_out);
    }
    if fade_in_cleared + fade_out_cleared == 0 {
        return Vec::new();
    }
    vec![serde_json::json!({
        "code": "clipPlacementFadeCleared",
        "severity": "info",
        "blocking": false,
        "clearedCount": fade_in_cleared + fade_out_cleared,
        "fadeInClearedCount": fade_in_cleared,
        "fadeOutClearedCount": fade_out_cleared,
        "placementCount": placements,
        "message": format!(
            "setClipPlacementFade 显式 null 清除了 {} 处摆放的淡化（fadeIn {} 侧、fadeOut {} 侧）；省略键才是保留现值",
            placements, fade_in_cleared, fade_out_cleared
        ),
    })]
}

/// 把泳道属性覆盖施加到基础泳道，并披露一切钳位（ISS-MYA8UYJY-D86577）：
/// 请求域越过目标固有域时按固有域钳位落盘（不再静默），且存量点若落在
/// 新有效域之外，一并钳到域内，使生效值与可写范围一致。编译与
/// warnings 共用这一份定义，口径不漂移。未提 `domain` 键时原样施加。
fn disclosed_lane_patch(
    base: &AutomationLane,
    patch: LanePatch,
    lane_name: &str,
) -> (AutomationLane, Vec<Value>) {
    let mut lane = patch.apply_to(base);
    let Some(requested) = patch.domain else {
        return (lane, Vec::new());
    };
    let mut warnings = Vec::new();
    let domain_json = |domain: AutomationValueDomain| serde_json::json!({ "min": domain.min(), "max": domain.max() });
    if let Some(requested) = requested {
        let effective = lane.effective_domain().expect("显式域必有有效域");
        if effective != requested {
            warnings.push(serde_json::json!({
                "code": "laneDomainClampedToNominal",
                "severity": "warning",
                "blocking": false,
                "lane": lane_name,
                "requestedDomain": domain_json(requested),
                "effectiveDomain": domain_json(effective),
                "nominalDomain": lane.target.nominal_domain().map(domain_json),
                "message": format!(
                    "setAutomationLane 请求的 domain [{}, {}] 超出 {lane_name} 固有域，\
                     已钳位为 [{}, {}] 落盘",
                    requested.min(), requested.max(), effective.min(), effective.max()
                ),
            }));
            lane.domain = Some(effective);
        }
    }
    if let Some(effective) = lane.effective_domain() {
        let mut clamped: Vec<Value> = Vec::new();
        let mut clamped_count = 0usize;
        for point in lane.points.values_mut() {
            if point.value < effective.min() || point.value > effective.max() {
                clamped_count += 1;
                let old_value = point.value;
                point.value = point.value.clamp(effective.min(), effective.max());
                clamped.push(serde_json::json!({
                    "pointId": point.id.to_canonical_string(),
                    "tick": point.tick,
                    "oldValue": old_value,
                    "newValue": point.value,
                }));
            }
        }
        clamped.sort_by_key(|sample| sample["tick"].as_u64().unwrap_or(u64::MAX));
        clamped.truncate(16);
        if clamped_count > 0 {
            warnings.push(serde_json::json!({
                "code": "laneDomainClampedExistingPoints",
                "severity": "warning",
                "blocking": false,
                "lane": lane_name,
                "domain": domain_json(effective),
                "clampedCount": clamped_count,
                "clampedPoints": clamped,
                "message": format!(
                    "setAutomationLane 新 domain [{}, {}] 使 {clamped_count} 个存量点越界，\
                     已钳到域内（生效值与可写范围一致）",
                    effective.min(), effective.max()
                ),
            }));
        }
    }
    (lane, warnings)
}

/// `setAutomationLane` 的域钳位披露（ISS-MYA8UYJY-D86577）：请求域被固有域
/// 钳位、或新域使存量点越界被钳时各报一条 warning，不再静默。
pub fn lane_domain_warnings(
    project: &YebanProjectV1,
    track_id: &EntityId,
    ops: &[NoteOp],
) -> Vec<Value> {
    let mut warnings = Vec::new();
    for op in ops {
        let NoteOp::SetLane {
            edit,
            track_id: op_track_id,
        } = op
        else {
            continue;
        };
        let LaneChange::Set(patch) = edit.change else {
            continue;
        };
        if patch.domain.is_none() {
            continue;
        }
        let target_track = op_track_id.unwrap_or(*track_id);
        let target = edit.spec.target(target_track);
        let base = project
            .track(&target_track)
            .ok()
            .and_then(|track| track.automation_lanes.get(&target).cloned())
            .unwrap_or_else(|| AutomationLane::implicit(target));
        warnings.extend(disclosed_lane_patch(&base, patch, edit.spec.kind.as_str()).1);
    }
    warnings
}

/// 拒绝**同一次调用里同一个场景被写两次**（`setScene`）。
pub fn reject_duplicate_scene_targets(ops: &[NoteOp]) -> Result<(), Fault> {
    let mut seen: Vec<(EntityId, usize)> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let NoteOp::SetScene { scene_id, .. } = op else {
            continue;
        };
        if let Some((_, first_index)) = seen.iter().find(|(id, _)| id == scene_id) {
            return Err(fault_json!(invalid_param, format!(
                    "同一次调用里同一个场景被写了两次: {scene_id} \
                     (opIndex {first_index} 与 {index}; 批内每条的撤销载荷都从\
                     调用前的文档读, 第二条必然对不上状态)"
                ), "reason": "duplicateSceneTarget",
                    "field": "sceneId",
                    "sceneId": scene_id.to_canonical_string(),
                    "firstOpIndex": *first_index,
                    "opIndex": index,
                    "hint": "同一个场景的多处修改请折成**一条** `setScene` \
                             (三个属性键可以一起给), 而不是两条",));
        }
        seen.push((*scene_id, index));
    }
    Ok(())
}

/// 拒绝**同一次调用里同一条路由边重复设置增益**（`setRoutingGain`）。
/// 与 `connectRouting` 重复 edgeId 的响亮拒绝保持一致，避免静默 last-wins。
pub fn reject_duplicate_routing_gains(ops: &[NoteOp]) -> Result<(), Fault> {
    let mut seen: Vec<(EntityId, usize)> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let NoteOp::SetRoutingGain { edge_id, .. } = op else {
            continue;
        };
        if let Some((_, first_index)) = seen.iter().find(|(id, _)| id == edge_id) {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "同一次调用里同一条路由边被重复设置增益 (edgeId={edge_id}, opIndex {first_index} 与 {index})；\
                     后一条会静默覆盖前一条，请合并为一条 `setRoutingGain`"
                ),
                "reason": "duplicateRoutingGainTarget",
                "edgeId": edge_id.to_canonical_string(),
                "firstOpIndex": *first_index,
                "opIndex": index,
                "hint": "同一条路由边只保留一条 `setRoutingGain`（增益请直接给最终值），不要在同批重复出现",
            ));
        }
        seen.push((*edge_id, index));
    }
    Ok(())
}

/// 拒绝**同批同音符的音高形状冲突写**：
/// - 同一 noteId 重复 `setNotePitchShape`（重复/相反 op 静默 last-wins）；
/// - `setNotePitchShape` 与 `setPitchBendPoint` 混用于同一 noteId；
/// - 同一 `(noteId, tick)` 重复 `setPitchBendPoint`。
pub fn reject_conflicting_pitch_shape_writes(ops: &[NoteOp]) -> Result<(), Fault> {
    #[derive(Clone, Copy)]
    enum PitchShapeWrite {
        Shape,
        Bend(u64),
    }
    let mut seen: BTreeMap<EntityId, Vec<(usize, PitchShapeWrite)>> = BTreeMap::new();
    for (index, op) in ops.iter().enumerate() {
        let (note_id, write) = match op {
            NoteOp::SetNotePitchShape { note_id, .. } => (*note_id, PitchShapeWrite::Shape),
            NoteOp::SetNotePitchBendPoint { note_id, tick, .. } => {
                (*note_id, PitchShapeWrite::Bend(*tick))
            }
            _ => continue,
        };
        let entries = seen.entry(note_id).or_default();
        for &(first_index, previous) in entries.iter() {
            let conflict = match (&write, &previous) {
                (PitchShapeWrite::Shape, PitchShapeWrite::Shape) => Some((
                    "duplicateNotePitchShapeTarget",
                    SET_NOTE_PITCH_SHAPE_KIND,
                    None,
                )),
                (PitchShapeWrite::Shape, PitchShapeWrite::Bend(tick)) => Some((
                    "pitchShapeBendPointConflict",
                    SET_PITCH_BEND_POINT_KIND,
                    Some(*tick),
                )),
                (PitchShapeWrite::Bend(tick), PitchShapeWrite::Shape) => Some((
                    "pitchShapeBendPointConflict",
                    SET_NOTE_PITCH_SHAPE_KIND,
                    Some(*tick),
                )),
                (PitchShapeWrite::Bend(tick), PitchShapeWrite::Bend(previous_tick))
                    if tick == previous_tick =>
                {
                    Some((
                        "duplicatePitchBendPointTarget",
                        SET_PITCH_BEND_POINT_KIND,
                        Some(*tick),
                    ))
                }
                (PitchShapeWrite::Bend(_), PitchShapeWrite::Bend(_)) => None,
            };
            let Some((reason, conflict_kind, tick)) = conflict else {
                continue;
            };
            let mut error = fault_json!(
                invalid_param,
                format!(
                    "同一次调用里音符 {note_id} 的音高形状写入冲突 ({reason}): opIndex {first_index} ({conflict_kind}) 与 opIndex {index} ({})；同批重复/相反写会静默 last-wins",
                    op.kind_name()
                ),
                "reason": reason,
                "noteId": note_id.to_canonical_string(),
                "firstOpIndex": first_index,
                "opIndex": index,
                "opKind": op.kind_name(),
                "conflictKind": conflict_kind,
                "hint": "同一个音符在同批只保留一条音高形状写入；`setNotePitchShape` 与 `setPitchBendPoint` 不要混用于同一音符，拆成多次调用或先合并曲线",
            );
            if let Some(tick) = tick
                && let Fault::Domain {
                    data: Some(Value::Object(obj)),
                    ..
                } = &mut error
            {
                obj.insert("tick".to_owned(), Value::from(tick));
            }
            return Err(error);
        }
        entries.push((index, write));
    }
    Ok(())
}

/// 拒绝**池级形态**（`removeClip`）与另外三路混用。
pub fn reject_remove_clip_conflicts(ops: &[NoteOp], placement_present: bool) -> Result<(), Fault> {
    let removing_clip = matches!(ops, [NoteOp::RemoveClip]);
    if ops.iter().any(|op| matches!(op, NoteOp::RemoveClip)) && !removing_clip {
        return Err(
            fault_json!(invalid_param, "`removeClip` 只能**单独**出现: 同一次调用不能既编辑一条片段又把它取走", "reason": "removeClipTakesNoOtherOps",
                "opKinds": ops.iter().map(NoteOp::kind_name).collect::<Vec<_>>(),
                "hint": "先做音符 / 音轨级编辑, 再单独一次调用取走池里那条材料",),
        );
    }
    if removing_clip && placement_present {
        return Err(
            fault_json!(invalid_param, "`removeClip` 与 `placement` 不能同给: 前者取走池里的材料, 后者动时间轴上的摆放", "reason": "removeClipIsNotPlacement",
                "hint": "先 `placement.kind: \"remove\"` 取走摆放, 再单独一次调用取走池里的材料",),
        );
    }
    Ok(())
}

/// 拒绝**音轨实体级形态**（`removeTrack`）与其它非 `removeTrack` 操作混用；
/// 允许全部都是 `removeTrack` 的多轨批量删除（重复 `trackId` 响亮拒绝）。
pub fn reject_remove_track_conflicts(
    ops: &[NoteOp],
    origins: &[OpOrigin],
    placement_present: bool,
) -> Result<(), Fault> {
    let Some((position, track_id)) = ops.iter().enumerate().find_map(|(position, op)| match op {
        NoteOp::RemoveTrack { track_id } => Some((position, *track_id)),
        _ => None,
    }) else {
        return Ok(());
    };
    // 错误归因到调用方提交的 `ops[i]`（多选展开后的下标要折回原下标）。
    let op_index = origins
        .get(position)
        .map_or(position, |origin| origin.source_index);
    let all_remove = ops
        .iter()
        .all(|op| matches!(op, NoteOp::RemoveTrack { .. }));
    if !all_remove {
        return Err(
            fault_json!(invalid_param, "`removeTrack` 只能**单独**出现: 同一次调用不能既取走一条音轨、又对它\
             (或对别的东西) 做别的编辑", "reason": "removeTrackTakesNoOtherOps",
                "opIndex": op_index,
                "trackId": track_id.to_canonical_string(),
                "opKinds": ops.iter().map(NoteOp::kind_name).collect::<Vec<_>>(),
                "hint": "取走音轨请单独一次调用; 要先把这条轨上的摆放/泳道清掉, 也请各自\
                         单独成一次调用 (批内每条的撤销载荷都从调用前的文档读)",),
        );
    }
    let mut seen = std::collections::BTreeSet::new();
    for (position, op) in ops.iter().enumerate() {
        if let NoteOp::RemoveTrack { track_id: tid } = op
            && !seen.insert(*tid)
        {
            let op_index = origins
                .get(position)
                .map_or(position, |origin| origin.source_index);
            return Err(fault_json!(
                invalid_param,
                format!("duplicate `removeTrack` for trackId {}", tid.to_canonical_string()),
                "reason": "duplicateRemoveTrack",
                "opIndex": op_index,
                "trackId": tid.to_canonical_string(),
            ));
        }
    }
    if placement_present {
        return Err(
            fault_json!(invalid_param, "`removeTrack` 与 `placement` 不能同给: 前者取走整条音轨, 后者在音轨上动摆放", "reason": "removeTrackIsNotPlacement",
                "opIndex": op_index,
                "trackId": track_id.to_canonical_string(),
                "hint": "先 `placement.kind: \"remove\"` 取走摆放, 再单独一次调用取走音轨",),
        );
    }
    Ok(())
}

/// 旧版工具层的**显式路由清理操作**：先断开端点命中该轨的边，再移除它的节点。
#[must_use]
pub fn routing_cleanup_ops(project: &YebanProjectV1, track_id: &EntityId) -> Vec<Op> {
    let mut ops = Vec::new();
    for edge in project.routing_graph.edges.values() {
        if edge.source_node == *track_id || edge.destination_node == *track_id {
            for track in project.tracks.values() {
                for (&lane_target, lane) in &track.automation_lanes {
                    if matches!(
                        lane_target,
                        yeban_model::project::AutomationTarget::SendGain { edge_id: e, .. }
                            if e == edge.id
                    ) {
                        ops.push(Op::RemoveAutomationLane {
                            target: lane_target,
                            previous_lane: lane.clone(),
                        });
                    }
                }
            }
            ops.push(Op::DisconnectRouting {
                edge_id: edge.id,
                previous_edge: *edge,
            });
        }
    }
    if project.routing_graph.nodes.contains(track_id) {
        ops.push(Op::RemoveRoutingNode { node: *track_id });
    }
    ops
}

/// 编译**纯音轨元数据**形态（`setTrackName` / `setTrackColor`）。
/// ISS-MXWC7YA4-CE3827：拒绝与真主总线同名的普通音轨，避免按名查找歧义。
fn reject_master_name_alias(
    project: &YebanProjectV1,
    new_name: &str,
    target: Option<EntityId>,
) -> Result<(), Fault> {
    let master_id = project.master_bus_track_id;
    if target == Some(master_id) {
        return Ok(());
    }
    let master_name = project
        .tracks
        .get(&master_id)
        .map_or("Master", |track| track.name.as_str());
    let candidate = new_name.trim();
    if candidate.eq_ignore_ascii_case(master_name.trim())
        || candidate.eq_ignore_ascii_case("master")
    {
        return Err(fault_json!(
            conflict,
            format!("音轨名 `{new_name}` 与真主总线同名，会造成按名查找歧义"),
            "reason": "trackNameConflictsWithMaster",
            "name": new_name,
            "masterTrackId": master_id.to_canonical_string(),
            "hint": "换一个不与主总线同名的音轨名",
        ));
    }
    Ok(())
}

/// T-FIX-2020284 / T-FIX-2020346：track/section 重名此前静默成功，随后按名
/// 寻址才响亮歧义。守卫按**批后终态**查重（不是逐 op 对批前/中间快照）：
/// 同批两条改成同一新名、addTrack 与改名撞名、section 同批同名都整批拒绝；
/// 同批互换/链式改名终态无重名则合法。存量重名（导入/GUI 产生）不追溯：
/// 只拦本批引入的名字与终态另一实体撞名。placement cue 名/编号同口径
/// （T-FIX-2020999 / T-FIX-2021313，同批互换编号合法）。单次建表
/// O((轨/段数+op 数) log)，不随批量改名平方放大。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BatchNameKey {
    Id(EntityId),
    /// `addTrack` 省略 trackId：身份编译期才派生，终态表里以 op 序号占位。
    Added(usize),
}

impl BatchNameKey {
    fn id(self) -> Option<EntityId> {
        match self {
            Self::Id(id) => Some(id),
            Self::Added(_) => None,
        }
    }

    fn describe(self, kind: &str) -> String {
        match self {
            Self::Id(id) => format!("{kind} {id}"),
            Self::Added(index) => format!("ops[{index}] 新建{kind}"),
        }
    }
}

/// 终态名表里查本批引入名（`introduced`：键 -> (op 序号, 引入名)）的撞名；
/// 撞名序号取参与撞名的引入 op 中最大者（同批同新名即第二条）。
/// `make_fault(name, existing, introduced_key, op_index)`。
fn reject_final_duplicate_names<'a>(
    final_names: &BTreeMap<BatchNameKey, &'a str>,
    introduced: &BTreeMap<BatchNameKey, (usize, &'a str)>,
    normalize: impl Fn(&str) -> String,
    make_fault: impl Fn(&str, BatchNameKey, BatchNameKey, usize) -> Fault,
) -> Result<(), Fault> {
    // 键取 NFC 规范形：存量 NFD 名与本批 NFC 名视觉相同也算撞名
    // （T-FIX-2020681），不许两条不可区分的同名实体共存。空键不参与
    // 唯一性（无名 cue 与空名实体可共存）。
    let mut seen: BTreeMap<String, BatchNameKey> = BTreeMap::new();
    for (&key, &name) in final_names {
        let normalized = normalize(name);
        if normalized.is_empty() {
            continue;
        }
        let Some(&existing) = seen.get(&normalized) else {
            seen.insert(normalized, key);
            continue;
        };
        match (introduced.get(&existing), introduced.get(&key)) {
            (Some(&(existing_op, existing_name)), Some(&(key_op, key_name))) => {
                let (op_index, display_name, introduced_key, other) = if key_op >= existing_op {
                    (key_op, key_name, key, existing)
                } else {
                    (existing_op, existing_name, existing, key)
                };
                return Err(make_fault(display_name, other, introduced_key, op_index));
            }
            (Some(&(op_index, display_name)), None) => {
                return Err(make_fault(display_name, key, existing, op_index));
            }
            (None, Some(&(op_index, display_name))) => {
                return Err(make_fault(display_name, existing, key, op_index));
            }
            // 双存量重名不追溯，只拦本批新造重名。
            (None, None) => {}
        }
    }
    Ok(())
}

fn duplicate_track_name_fault(
    name: &str,
    existing: BatchNameKey,
    introduced: BatchNameKey,
    op_index: usize,
) -> Fault {
    fault_json!(
        conflict,
        format!(
            "音轨名 `{name}` 在本批终态被{}与{}同时使用，重名会造成按名查找歧义",
            existing.describe("音轨"),
            introduced.describe("音轨")
        ),
        "reason": "duplicateTrackName",
        "name": name,
        "existingTrackId": existing.id().map(|id| id.to_canonical_string()),
        "trackId": introduced.id().map(|id| id.to_canonical_string()),
        "opIndex": op_index,
        "hint": "换一个未被占用的音轨名，或先改掉既有音轨的名字（同批互换名字可直接同批提交）",
    )
}

fn duplicate_section_name_fault(
    name: &str,
    existing: BatchNameKey,
    introduced: BatchNameKey,
    op_index: usize,
) -> Fault {
    fault_json!(
        conflict,
        format!(
            "段落名 `{name}` 在本批终态被{}与{}同时使用，重名会造成按名查找歧义",
            existing.describe("段落"),
            introduced.describe("段落")
        ),
        "reason": "duplicateSectionName",
        "name": name,
        "existingSectionId": existing.id().map(|id| id.to_canonical_string()),
        "sectionId": introduced.id().map(|id| id.to_canonical_string()),
        "opIndex": op_index,
        "hint": "换一个未被占用的段落名，或先改掉既有段落的名字（同批互换名字可直接同批提交）",
    )
}

/// track/section 名唯一性键：trim 后取 NFC 规范形（大小写敏感）。
fn display_name_key(name: &str) -> String {
    normalize_display_name(name.trim())
}

/// placement cue 名唯一性键：与 cue 编号同一口径（trim 后 ASCII 大小写
/// 不敏感），再叠 NFC 规范形；空名不参与（见
/// [`reject_final_duplicate_names`] 的空键跳过）。
pub(crate) fn placement_cue_name_key(name: &str) -> String {
    normalize_display_name(name.trim()).to_ascii_lowercase()
}

/// cue 名撞名错误（T-FIX-2020999）：与重复编号同一结构化口径，点名冲突
/// placement 及其终态编号、所在音轨与起始 tick，整批原子拒绝。
fn duplicate_placement_cue_name_fault(
    project: &YebanProjectV1,
    final_names: &BTreeMap<BatchNameKey, &str>,
    final_numbers: &BTreeMap<EntityId, String>,
    name: &str,
    existing: BatchNameKey,
    introduced: BatchNameKey,
    op_index: usize,
) -> Fault {
    // existingName 报已存 cue 的真实名称（与编号冲突同口径，取终态表），
    // 不回显提案输入的大小写/首尾空格变体；输入值只进 proposedName。
    let existing_name = final_names.get(&existing).copied().unwrap_or_default();
    let conflicting_id = existing.id();
    let conflicting_number = conflicting_id
        .and_then(|id| final_numbers.get(&id).cloned())
        .unwrap_or_default();
    let conflicting_placement = conflicting_id.and_then(|id| {
        project.tracks.iter().find_map(|(track_id, track)| {
            track
                .clips
                .get(&id)
                .map(|placement| (*track_id, placement.start_tick))
        })
    });
    fault_json!(
        conflict,
        format!(
            "placement {} 的 cue 名称 `{name}` 与已有 placement {} 的 cue 名称 `{existing_name}` 重复（编号 `{conflicting_number}`）；cue 名称在工程内唯一（trim 后 ASCII 大小写不敏感，空名不参与），整批已原子拒绝，工程状态未变",
            introduced.id().map_or_else(|| "?".to_owned(), |id| id.to_canonical_string()),
            existing.id().map_or_else(|| "?".to_owned(), |id| id.to_canonical_string())
        ),
        "reason": "duplicatePlacementCueName",
        "name": name,
        "nameKey": placement_cue_name_key(name),
        "placementId": introduced.id().map(|id| id.to_canonical_string()),
        "proposedName": name,
        "conflictingPlacementId": conflicting_id.map(|id| id.to_canonical_string()),
        "existingName": existing_name,
        "existingNumber": conflicting_number.clone(),
        "conflictingNumber": conflicting_number,
        "conflictingTrackId": conflicting_placement.map(|(track_id, _)| track_id.to_canonical_string()),
        "conflictingTick": conflicting_placement.map(|(_, tick)| tick),
        "opIndex": op_index,
        "stateChanged": false,
        "nextStep": "改用工程内唯一的 cue 名称，或先给占用该名称的摆放改名/清除名称后重试（同批互换名字可直接同批提交）；省略字段保留原值，null 清除",
        "hint": "cue 名称跨 placement 唯一，与 cue 编号同一口径",
    )
}

/// cue 编号撞号错误（T-FIX-2021313）：按批后终态判定，与 cue 名撞名
/// 同一结构化口径；同批互换编号终态唯一合法，终态真重复整批原子拒绝。
fn duplicate_placement_cue_number_fault(
    final_names: &BTreeMap<BatchNameKey, &str>,
    final_numbers: &BTreeMap<BatchNameKey, String>,
    number: &str,
    existing: BatchNameKey,
    introduced: BatchNameKey,
    op_index: usize,
) -> Fault {
    let existing_number = final_numbers.get(&existing).cloned().unwrap_or_default();
    let existing_name = final_names.get(&existing).copied().unwrap_or_default();
    fault_json!(
        conflict,
        format!(
            "placement {} 的 cue 编号 `{number}` 与已有 placement {} 的 cue 编号 `{existing_number}`（名称 `{existing_name}`）重复；cue 编号在工程内唯一（trim 后 ASCII 大小写不敏感，空编号不参与），整批已原子拒绝，工程状态未变",
            introduced.id().map_or_else(|| "?".to_owned(), |id| id.to_canonical_string()),
            existing.id().map_or_else(|| "?".to_owned(), |id| id.to_canonical_string())
        ),
        "reason": "duplicatePlacementCueNumber",
        "placementId": introduced.id().map(|id| id.to_canonical_string()),
        "conflictingPlacementId": existing.id().map(|id| id.to_canonical_string()),
        "number": number,
        "numberKey": yeban_model::PlacementCue::number_uniqueness_key(number),
        "existingNumber": existing_number,
        "existingName": existing_name,
        "opIndex": op_index,
        "stateChanged": false,
        "nextStep": "改用工程内唯一的 cue 编号，或先给占用该编号的摆放改号/清除编号后重试（同批互换编号可直接同批提交）；省略字段保留原值，null 清除",
    )
}

/// 编译前按批后终态校验 track/section/cue 名与 cue 编号唯一性（见上）。
/// 目标不存在、重复新建等形态不在此判（编译循环响亮拒绝），终态表只收
/// 顺序上可达的写入。
fn validate_batch_final_uniqueness(project: &YebanProjectV1, ops: &[NoteOp]) -> Result<(), Fault> {
    // T-FIX-2021221：同一音轨同批两次 setTrackName 在编译期统一拒绝，
    // dryRun、autoMerge:false 提案创建与 autoMerge:true 三面同口径。
    // 此前只有 autoMerge:true 的 fast-edit 逐 op 对批前文档 precheck
    // 会响亮拒绝，dryRun 却报 wouldChangeState=true 成功、提案合并
    // 静默 last-wins 覆盖第一条改名。已落盘的旧提案由提案合并侧的
    // duplicate_set_track_name_conflict 同口径拦截。
    let mut renamed: BTreeMap<EntityId, (usize, &str)> = BTreeMap::new();
    for (index, op) in ops.iter().enumerate() {
        let NoteOp::SetTrackName {
            track_id, new_name, ..
        } = op
        else {
            continue;
        };
        if let Some(&(first_index, first_name)) = renamed.get(track_id) {
            return Err(fault_json!(
                conflict,
                format!(
                    "同一音轨 {track_id} 在同批被 setTrackName 两次（opIndex {first_index} 改为 `{first_name}`、opIndex {index} 改为 `{new_name}`），整批已原子拒绝，工程状态未变"
                ),
                "reason": "duplicateSetTrackNameTarget",
                "trackId": track_id.to_canonical_string(),
                "firstOpIndex": first_index,
                "opIndex": index,
                "firstName": first_name,
                "name": new_name,
                "stateChanged": false,
                "hint": "同一音轨只保留一条 setTrackName（直接给最终名字）；两条轨改名互换或改成不同名字可同批提交",
            ));
        }
        renamed.insert(*track_id, (index, new_name.as_str()));
    }
    if ops.iter().any(|op| {
        matches!(
            op,
            NoteOp::SetTrackName { .. }
                | NoteOp::AddTrack { .. }
                | NoteOp::DuplicateTrack { name: Some(_), .. }
        )
    }) {
        let mut final_names: BTreeMap<BatchNameKey, &str> = project
            .tracks
            .values()
            .map(|track| (BatchNameKey::Id(track.id), track.name.as_str()))
            .collect();
        let mut introduced: BTreeMap<BatchNameKey, (usize, &str)> = BTreeMap::new();
        for (index, op) in ops.iter().enumerate() {
            match op {
                NoteOp::AddTrack {
                    track,
                    derived_id_from_batch,
                } => {
                    let key = match derived_id_from_batch {
                        Some(_) => BatchNameKey::Added(index),
                        None => BatchNameKey::Id(track.id),
                    };
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        final_names.entry(key)
                    {
                        entry.insert(track.name.as_str());
                        introduced.insert(key, (index, track.name.as_str()));
                    }
                }
                NoteOp::SetTrackName {
                    track_id, new_name, ..
                } => {
                    let key = BatchNameKey::Id(*track_id);
                    if let std::collections::btree_map::Entry::Occupied(mut entry) =
                        final_names.entry(key)
                    {
                        entry.insert(new_name.as_str());
                        introduced.insert(key, (index, new_name.as_str()));
                    }
                }
                NoteOp::RemoveTrack { track_id } => {
                    let key = BatchNameKey::Id(*track_id);
                    final_names.remove(&key);
                    introduced.remove(&key);
                }
                NoteOp::DuplicateTrack {
                    new_track_id,
                    name: Some(name),
                    ..
                } => {
                    let key = match new_track_id {
                        Some(id) => BatchNameKey::Id(*id),
                        None => BatchNameKey::Added(index),
                    };
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        final_names.entry(key)
                    {
                        entry.insert(name.as_str());
                        introduced.insert(key, (index, name.as_str()));
                    }
                }
                _ => {}
            }
        }
        reject_final_duplicate_names(
            &final_names,
            &introduced,
            display_name_key,
            duplicate_track_name_fault,
        )?;
    }
    if ops.iter().any(|op| matches!(op, NoteOp::SetSection { .. })) {
        let mut final_names: BTreeMap<BatchNameKey, &str> = project
            .sections
            .values()
            .map(|section| (BatchNameKey::Id(section.id), section.name.as_str()))
            .collect();
        let mut introduced: BTreeMap<BatchNameKey, (usize, &str)> = BTreeMap::new();
        for (index, op) in ops.iter().enumerate() {
            match op {
                NoteOp::SetSection {
                    section_id,
                    create,
                    patch,
                } => {
                    let key = BatchNameKey::Id(*section_id);
                    if *create {
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            final_names.entry(key)
                        {
                            let name = patch.name.as_deref().unwrap_or("");
                            entry.insert(name);
                            introduced.insert(key, (index, name));
                        }
                    } else if let Some(name) = patch.name.as_deref()
                        && let std::collections::btree_map::Entry::Occupied(mut entry) =
                            final_names.entry(key)
                    {
                        entry.insert(name);
                        introduced.insert(key, (index, name));
                    }
                }
                NoteOp::RemoveSection { section_id, .. } => {
                    let key = BatchNameKey::Id(*section_id);
                    final_names.remove(&key);
                    introduced.remove(&key);
                }
                _ => {}
            }
        }
        reject_final_duplicate_names(
            &final_names,
            &introduced,
            display_name_key,
            duplicate_section_name_fault,
        )?;
    }
    // T-FIX-2020999 / T-FIX-2021313：placement cue 名与编号同一唯一
    // 口径，均按批后终态判定（同批互换名/编号、改走后腾位终态无冲突
    // 合法）。终态表只收现存摆放的 cue（孤儿 cue 不参与）；本批只写
    // 编号/备注不引入名字，存量重名/重号不追溯。编号的「引入」与逐 op
    // 编译守卫同口径：合并后 cue 真改值才算引入（同值/空操作不因存量
    // 重号被拦），故只改名不改号也会带入原编号参与终态判定。批内新建
    // 摆放（duplicateTrack 派生等）不在终态表内，其 cue 编号仍由编译
    // 循环逐 op 守卫（见 known_cue_placements）。
    if ops
        .iter()
        .any(|op| matches!(op, NoteOp::SetClipPlacementCue { .. }))
    {
        let live: BTreeMap<EntityId, EntityId> = project
            .tracks
            .iter()
            .flat_map(|(track_id, track)| {
                track
                    .clips
                    .keys()
                    .map(move |placement_id| (*placement_id, *track_id))
            })
            .collect();
        let mut final_names: BTreeMap<BatchNameKey, &str> = project
            .placement_cues
            .iter()
            .filter(|(placement_id, _)| live.contains_key(placement_id))
            .map(|(placement_id, cue)| (BatchNameKey::Id(*placement_id), cue.name.as_str()))
            .collect();
        // 冲突披露用终态编号（同批改号后的编号才是终态事实）。
        let mut final_numbers: BTreeMap<EntityId, String> = project
            .placement_cues
            .iter()
            .map(|(placement_id, cue)| (*placement_id, cue.number.clone()))
            .collect();
        let mut final_number_table: BTreeMap<BatchNameKey, String> = project
            .placement_cues
            .iter()
            .filter(|(placement_id, _)| live.contains_key(placement_id))
            .map(|(placement_id, cue)| (BatchNameKey::Id(*placement_id), cue.number.clone()))
            .collect();
        let mut introduced_names: BTreeMap<BatchNameKey, (usize, &str)> = BTreeMap::new();
        let mut introduced_numbers: BTreeMap<BatchNameKey, (usize, String)> = BTreeMap::new();
        for (index, op) in ops.iter().enumerate() {
            match op {
                NoteOp::SetClipPlacementCue {
                    placement_id,
                    name,
                    number,
                    notes,
                    standby,
                    ..
                } => {
                    if let Some(number) = number {
                        final_numbers.insert(*placement_id, number.clone().unwrap_or_default());
                    }
                    if !live.contains_key(placement_id) {
                        continue;
                    }
                    let key = BatchNameKey::Id(*placement_id);
                    match name {
                        Some(Some(new_name)) => {
                            final_names.insert(key, new_name.as_str());
                            introduced_names.insert(key, (index, new_name.as_str()));
                        }
                        Some(None) => {
                            final_names.remove(&key);
                            introduced_names.remove(&key);
                        }
                        None => {}
                    }
                    // 合并口径与编译循环一致：省略字段保留调用前现值。
                    let old_cue = project.placement_cues.get(placement_id);
                    let mut merged = old_cue.cloned().unwrap_or_default();
                    if let Some(value) = name {
                        merged.name = value.clone().unwrap_or_default();
                    }
                    if let Some(value) = number {
                        merged.number = value.clone().unwrap_or_default();
                    }
                    if let Some(value) = notes {
                        merged.notes = value.clone().unwrap_or_default();
                    }
                    if let Some(value) = standby {
                        merged.standby = *value;
                    }
                    final_number_table.insert(key, merged.number.clone());
                    if old_cue != (!merged.is_empty()).then_some(&merged) {
                        introduced_numbers.insert(key, (index, merged.number));
                    } else {
                        introduced_numbers.remove(&key);
                    }
                }
                NoteOp::RemoveTrack { track_id } => {
                    for (placement_id, owner) in &live {
                        if owner == track_id {
                            let key = BatchNameKey::Id(*placement_id);
                            final_names.remove(&key);
                            introduced_names.remove(&key);
                            final_number_table.remove(&key);
                            introduced_numbers.remove(&key);
                        }
                    }
                }
                _ => {}
            }
        }
        reject_final_duplicate_names(
            &final_names,
            &introduced_names,
            placement_cue_name_key,
            |name, existing, introduced_key, op_index| {
                duplicate_placement_cue_name_fault(
                    project,
                    &final_names,
                    &final_numbers,
                    name,
                    existing,
                    introduced_key,
                    op_index,
                )
            },
        )?;
        let final_number_refs: BTreeMap<BatchNameKey, &str> = final_number_table
            .iter()
            .map(|(key, number)| (*key, number.as_str()))
            .collect();
        let introduced_number_refs: BTreeMap<BatchNameKey, (usize, &str)> = introduced_numbers
            .iter()
            .map(|(key, (index, number))| (*key, (*index, number.as_str())))
            .collect();
        reject_final_duplicate_names(
            &final_number_refs,
            &introduced_number_refs,
            |number| yeban_model::PlacementCue::number_uniqueness_key(number).unwrap_or_default(),
            |number, existing, introduced_key, op_index| {
                duplicate_placement_cue_number_fault(
                    &final_names,
                    &final_number_table,
                    number,
                    existing,
                    introduced_key,
                    op_index,
                )
            },
        )?;
    }
    Ok(())
}

/// `duplicateTrack` 编译（ISS-MYA0PEK2-F29E41）：与 GUI `track-duplicate`
/// （`yeban-app` 的 `bridge::track_duplicate_ops`）同语义 —— 新轨插在源轨
/// 正下方，片段池条目/摆放/take 组深拷贝，设备/逐件链/预制前任换新身份，
/// 自动化与宏映射目标重映射到新轨（发送增益泳道随复制的出边重映射，指向
/// 未复制边（如自发送）的泳道/映射丢弃），源轨全部出边（到总线/发送/侧链
/// 键）复制一份；录音准备与冻结不随复制；文件夹子轨、场景插槽、指向源轨
/// 的入边与摆放 cue 不复制。身份全部决定论派生（种子含新轨身份），
/// dryRun 与真调用同一结果；显式 `newTrackId`/`name` 撞既有实体响亮拒绝。
fn compile_duplicate_track(
    project: &YebanProjectV1,
    initial_project: &YebanProjectV1,
    source_id: EntityId,
    new_track_id: Option<EntityId>,
    name: Option<&str>,
) -> Result<Op, Fault> {
    let source = project.tracks.get(&source_id).ok_or_else(|| {
        fault_json!(entity_not_found, format!("工程里没有身份 {source_id} 的音轨, 没有音轨可以复制"), "trackId": source_id.to_canonical_string(),
            "reason": "trackNotFound",
            "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出")
    })?;
    if is_master_bus_track(project, source_id, source) {
        return Err(fault_json!(conflict, format!(
                "身份 {source_id} 是工程的主总线 (名字 `{}`), 主总线不可复制",
                source.name
            ), "trackId": source_id.to_canonical_string(),
            "masterBusTrackId": project.master_bus_track_id.to_canonical_string(),
            "reason": "masterBusTrackCannotBeDuplicated",
            "hint": "主总线是唯一的声学出口; 本形态只复制**非**主总线音轨"));
    }
    // 显式名撞既有轨名（含同批先建）响亮拒绝，与 setTrackName 同口径；
    // 缺省名 "{源名} copy" 重名自动加序号，永不静默撞名。
    let resolved_name = match name {
        Some(explicit) => {
            reject_master_name_alias(project, explicit, None)?;
            if let Some(existing) = project.tracks.values().find(|track| track.name == explicit) {
                return Err(fault_json!(conflict, format!(
                        "音轨名 `{explicit}` 已被音轨 {} 使用，重名会造成按名查找歧义",
                        existing.id
                    ), "reason": "duplicateTrackName",
                    "name": explicit,
                    "existingTrackId": existing.id.to_canonical_string(),
                    "hint": "换一个未被占用的音轨名，或省略 `name` 让服务端派生 \"{源名} copy\""));
            }
            explicit.to_owned()
        }
        None => {
            let base = format!("{} copy", source.name);
            let mut candidate = base.clone();
            let mut suffix = 2_u32;
            while project.tracks.values().any(|track| track.name == candidate) {
                candidate = format!("{base} {suffix}");
                suffix += 1;
            }
            candidate
        }
    };
    let new_track_id = new_track_id.unwrap_or_else(|| {
        deterministic_id(&format!(
            "track-copy:{}:{resolved_name}",
            source_id.to_canonical_string()
        ))
    });
    reject_cross_namespace_collision(
        project,
        Some(initial_project),
        new_track_id,
        "newTrackId",
        "track",
        None,
    )?;
    if project.tracks.contains_key(&new_track_id) {
        let same_call = holder_created_in_same_call(Some(initial_project), new_track_id);
        return Err(fault_json!(conflict, if same_call {
                format!("同一次调用里先前的操作已经创建了身份 {new_track_id} 的音轨, `duplicateTrack` 不覆盖同批刚创建的音轨")
            } else {
                format!("工程的 tracks 里已经有身份 {new_track_id} 的音轨, `duplicateTrack` 不覆盖既有音轨")
            }, "trackId": new_track_id.to_canonical_string(),
            "reason": "trackAlreadyExists",
            "holderOrigin": holder_origin_name(same_call),
            "hint": "省略 `newTrackId` 让服务端决定论派生, 或换一个未被占用的 26 字符 ULID"));
    }

    // 决定论子身份：种子含新轨身份；与工程既有身份相撞时加盐避开
    // （同状态重演结果一致，dryRun 与真调用同一身份集）。
    let mut used: std::collections::HashSet<EntityId> =
        collect_all_entity_ids(project).into_iter().collect();
    used.insert(new_track_id);
    let mut mint = |seed: String| -> EntityId {
        let mut salt = 0_u64;
        let mut fresh = deterministic_id(&format!("{seed}:{salt}"));
        while used.contains(&fresh) {
            salt = salt.saturating_add(1);
            fresh = deterministic_id(&format!("{seed}:{salt}"));
        }
        used.insert(fresh);
        fresh
    };
    let new_track_key = new_track_id.to_canonical_string();

    // 出边先行：自动化/宏映射的 SendGain 目标要靠这张旧边→新边表重映射。
    let mut edge_map: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    let mut new_edges: Vec<RoutingEdge> = Vec::new();
    for edge in project.routing_graph.edges.values() {
        if edge.source_node == source_id && edge.destination_node != source_id {
            let mut copy = *edge;
            copy.id = mint(format!(
                "track-copy-edge:{new_track_key}:{}",
                edge.id.to_canonical_string()
            ));
            copy.source_node = new_track_id;
            edge_map.insert(edge.id, copy.id);
            new_edges.push(copy);
        }
    }
    let remap_target = |target: AutomationTarget| -> Option<AutomationTarget> {
        Some(match target {
            AutomationTarget::TrackVolume { .. } => AutomationTarget::TrackVolume {
                track_id: new_track_id,
            },
            AutomationTarget::TrackPan { .. } => AutomationTarget::TrackPan {
                track_id: new_track_id,
            },
            AutomationTarget::SendGain { edge_id, .. } => AutomationTarget::SendGain {
                track_id: new_track_id,
                edge_id: *edge_map.get(&edge_id)?,
            },
            AutomationTarget::DeviceParam {
                slot_index,
                param_index,
                ..
            } => AutomationTarget::DeviceParam {
                track_id: new_track_id,
                slot_index,
                param_index,
            },
            AutomationTarget::Macro { macro_index, .. } => AutomationTarget::Macro {
                track_id: new_track_id,
                macro_index,
            },
            AutomationTarget::MidiCc {
                controller,
                channel,
                ..
            } => AutomationTarget::MidiCc {
                track_id: new_track_id,
                controller,
                channel,
            },
        })
    };

    // 片段池条目深拷贝（同一旧条目被多条摆放/take 引用时只拷一份，
    // 保留源轨内部的链接结构；与源轨不再共享，改副本不回写源轨）。
    let mut clip_map: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    let mut add_clip_ops: Vec<Op> = Vec::new();
    let duplicate_entry = |old_id: EntityId,
                           clip_map: &mut BTreeMap<EntityId, EntityId>,
                           add_clip_ops: &mut Vec<Op>,
                           mint: &mut dyn FnMut(String) -> EntityId|
     -> Result<EntityId, Fault> {
        if let Some(new_id) = clip_map.get(&old_id) {
            return Ok(*new_id);
        }
        let entry = project.clip_pool.get(&old_id).ok_or_else(|| {
            fault_json!(entity_not_found, format!(
                    "源轨片段内容 {old_id} 不在片段池里, 无法复制整轨"
                ), "clipId": old_id.to_canonical_string(),
                "reason": "duplicateTrackClipNotInPool",
                "hint": "工程数据不一致; 先用 `yeban_query_project` 核对 clip_pool 与摆放引用")
        })?;
        let mut copy = entry.clone();
        copy.id = mint(format!(
            "track-copy-clip:{new_track_key}:{}",
            old_id.to_canonical_string()
        ));
        if let ClipContent::Midi { notes } = &mut copy.content {
            let old_notes: Vec<_> = notes.values().cloned().collect();
            notes.clear();
            for mut note in old_notes {
                note.id = mint(format!(
                    "track-copy-note:{}:{}",
                    copy.id.to_canonical_string(),
                    note.id.to_canonical_string()
                ));
                notes.insert(note.id, note);
            }
        }
        let new_id = copy.id;
        clip_map.insert(old_id, new_id);
        add_clip_ops.push(Op::AddClip { clip: copy });
        Ok(new_id)
    };

    let mut new_track = source.clone();
    new_track.id = new_track_id;
    new_track.name = resolved_name.clone();
    new_track.armed = None;
    new_track.frozen = None;
    // T-FIX-2021093：旧设备→副本设备表，自动化泳道的 bound_device_id
    // 必须随设备换新身份一并重映射，否则副本泳道仍绑定原轨设备，
    // 删原轨后悬空、moveDevice 后静默改错参数。
    let mut device_map: BTreeMap<EntityId, EntityId> = BTreeMap::new();
    for device in &mut new_track.devices {
        let old_id = device.id;
        device.id = mint(format!(
            "track-copy-device:{new_track_key}:{}",
            old_id.to_canonical_string()
        ));
        device_map.insert(old_id, device.id);
    }
    let copy_device_ids: Vec<EntityId> = new_track.devices.iter().map(|device| device.id).collect();
    for (chain_index, chain) in new_track.lane_chains.iter_mut().enumerate() {
        for device in &mut chain.devices {
            device.id = mint(format!(
                "track-copy-lane-device:{new_track_key}:{chain_index}:{}",
                device.id.to_canonical_string()
            ));
        }
    }
    let remap_macros = |macros: &[yeban_model::project::MacroParameter]| {
        macros
            .iter()
            .map(|macro_parameter| {
                let mut copy = macro_parameter.clone();
                copy.mappings = macro_parameter
                    .mappings
                    .iter()
                    .filter_map(|mapping| {
                        remap_target(mapping.target).map(|target| {
                            yeban_model::project::MacroMapping {
                                target,
                                depth: mapping.depth,
                            }
                        })
                    })
                    .collect();
                copy
            })
            .collect::<Vec<_>>()
    };
    new_track.macros = remap_macros(&source.macros);
    if let Some(preset) = &mut new_track.preset
        && let Some(previous) = &mut preset.previous
    {
        previous.macros = remap_macros(&previous.macros);
        for device in &mut previous.devices {
            device.id = mint(format!(
                "track-copy-preset-device:{new_track_key}:{}",
                device.id.to_canonical_string()
            ));
        }
    }
    new_track.automation_lanes = source
        .automation_lanes
        .values()
        .filter_map(|lane| {
            let target = remap_target(lane.target)?;
            let mut copy = lane.clone();
            copy.target = target;
            // 已绑定的泳道重映射到副本设备；源轨上本就悬空的绑定原样
            // 保留（装载期响亮披露，不静默改绑到槽位顶替设备）；未绑定
            // 的旧泳道绑到副本同槽设备，与复制时刻的实际应用对象一致。
            copy.bound_device_id = match lane.bound_device_id {
                Some(old_id) => Some(device_map.get(&old_id).copied().unwrap_or(old_id)),
                None => match target {
                    AutomationTarget::DeviceParam { slot_index, .. } => {
                        copy_device_ids.get(slot_index).copied()
                    }
                    _ => None,
                },
            };
            copy.points = lane
                .points
                .values()
                .map(|point| {
                    let mut point = *point;
                    point.id = mint(format!(
                        "track-copy-point:{new_track_key}:{}",
                        point.id.to_canonical_string()
                    ));
                    (point.id, point)
                })
                .collect();
            Some((target, copy))
        })
        .collect();

    let mut new_clips: BTreeMap<EntityId, ClipPlacement> = BTreeMap::new();
    let mut take_ops: Vec<Op> = Vec::new();
    for placement in source.clips.values() {
        let mut copy = *placement;
        copy.id = mint(format!(
            "track-copy-placement:{new_track_key}:{}",
            placement.id.to_canonical_string()
        ));
        copy.clip_id = duplicate_entry(
            placement.clip_id,
            &mut clip_map,
            &mut add_clip_ops,
            &mut mint,
        )?;
        if let Some(group) = project.take_groups.get(&placement.id) {
            let mut takes = Vec::with_capacity(group.takes.len());
            for take in &group.takes {
                takes.push(duplicate_entry(
                    *take,
                    &mut clip_map,
                    &mut add_clip_ops,
                    &mut mint,
                )?);
            }
            let new_group = yeban_model::project::TakeGroup {
                id: copy.id,
                takes,
                active_take: group.active_take,
                comp_regions: group.comp_regions.clone(),
            };
            take_ops.push(Op::SetClipTakes {
                track_id: new_track_id,
                placement_id: copy.id,
                old_clip_id: copy.clip_id,
                new_clip_id: copy.clip_id,
                old_group: None,
                new_group: Some(new_group),
            });
        }
        new_clips.insert(copy.id, copy);
    }
    new_track.clips = new_clips;

    let index = project
        .display_track_ids()
        .iter()
        .position(|id| *id == source_id)
        .map(|position| position + 1);
    let mut ops = add_clip_ops;
    ops.push(Op::AddTrack {
        track: new_track,
        index,
    });
    ops.push(Op::AddRoutingNode { node: new_track_id });
    let mut extra_nodes: Vec<EntityId> = Vec::new();
    for edge in &new_edges {
        if !project.routing_graph.nodes.contains(&edge.destination_node)
            && !extra_nodes.contains(&edge.destination_node)
        {
            extra_nodes.push(edge.destination_node);
            ops.push(Op::AddRoutingNode {
                node: edge.destination_node,
            });
        }
    }
    ops.extend(
        new_edges
            .into_iter()
            .map(|edge| Op::ConnectRouting { edge }),
    );
    ops.extend(take_ops);
    Ok(Op::Batch {
        description: format!(
            "duplicateTrack {} → {}（{resolved_name}）",
            source_id.to_canonical_string(),
            new_track_id.to_canonical_string()
        ),
        ops,
    })
}

fn compile_track_metadata_op(project: &YebanProjectV1, op: &NoteOp) -> Result<Option<Op>, Fault> {
    match op {
        NoteOp::SetTrackName {
            track_id, new_name, ..
        } => {
            let track = require_track(project, track_id, "trackNotFound", "没有名字可以改")?;
            reject_master_name_alias(project, new_name, Some(*track_id))?;
            Ok(Some(Op::SetTrackName {
                track_id: *track_id,
                old_name: track.name.clone(),
                new_name: new_name.clone(),
            }))
        }
        NoteOp::SetTrackColor {
            track_id,
            new_color,
            ..
        } => {
            let track = require_track(project, track_id, "trackNotFound", "没有色标可以改")?;
            Ok(Some(Op::SetTrackColor {
                track_id: *track_id,
                old_color: track.color.clone(),
                new_color: new_color.clone(),
            }))
        }
        _ => Ok(None),
    }
}

/// **服务端为 `create: true` 省略 `clipId` 时派生的片段身份**（T-FIX-830）。
#[must_use]
pub fn mint_create_clip_id(track_id: &EntityId, ops: &[NoteOp]) -> EntityId {
    let mut notes: Vec<String> = Vec::new();
    for op in ops {
        if let NoteOp::Add { note } = op {
            notes.push(serde_json::to_string(&**note).expect("音符序列化不失败"));
        }
    }
    notes.sort_unstable();
    deterministic_id(&format!(
        "create-clip:{}:{}",
        track_id.to_canonical_string(),
        notes.join(",")
    ))
}

/// **材料创建**形态的编译（`arguments.create: true`）：把一组 `add` 折成**一条**
fn insert_new_note(
    notes: &mut BTreeMap<EntityId, MidiNote>,
    note: MidiNote,
    op_index: usize,
    note_index: Option<usize>,
) -> Result<(), Fault> {
    if notes.insert(note.id, note.clone()).is_some() {
        let message = match note_index {
            Some(index) => format!(
                "同一次调用里 `notes[{index}]` 与先前的音符用了同一个音符身份 {}",
                note.id
            ),
            None => format!("同一次调用里两个 `add` 用了同一个音符身份 {}", note.id),
        };
        let mut fault = fault_json!(invalid_param, message, "reason": "duplicateNoteId",
            "field": "noteId",
            "noteId": note.id.to_canonical_string(),
            "holderOrigin": holder_origin_name(true),
            "opIndex": op_index,);
        if let Some(index) = note_index
            && let Fault::Domain {
                data: Some(Value::Object(obj)),
                ..
            } = &mut fault
        {
            obj.insert("noteIndex".to_owned(), Value::from(index));
        }
        return Err(fault);
    }
    Ok(())
}

/// T-FIX-1392：`create: true` 的内容依赖形态统一拒绝口径（含回执 `supportedKindsWhenCreating`）。
fn create_requires_add_ops_fault(received: &str) -> Fault {
    fault_json!(invalid_param, format!(
            "`create: true` 时 `ops` 只允许 `add`/`addNotes`/`addChord`、\
             纯音轨元数据 (`setTrackName`/`setTrackColor`) 与不依赖片段内容的音轨级 \
             `setParam` (`TrackVolume`/`TrackPan`) —— 新片段里还没有音符可以被 \
             `delete`/`move`/`velocity` 指向; 片段级、摆放级、设备级、自动化级形态都依赖既有内容; \
             池级的 `removeClip` 更是与「建」相反的一步。实际收到 `{received}`"
        ), "reason": "createRequiresAddOps",
            "supportedKindsWhenCreating": [
                "add", ADD_NOTES_KIND, ADD_CHORD_KIND,
                SET_TRACK_NAME_KIND, SET_TRACK_COLOR_KIND, SET_PARAM_KIND,
            ],
            "received": received,
            "nextStep": {
                "action": "create:true 只建新片段；被拒的 op 不要丢：把非 add 的 op（如 setLyrics）保留在第二次 yeban_edit_notes 调用里（去掉 create:true，带上新建片段的 clipId），或先建片段再单独写",
                "needsReplacement": true,
            },)
}

/// 音轨级静态参数唯一值域定义（`setParam` 钳位、越界拒绝与建片段共用）。
#[derive(Clone, Copy)]
struct TrackLevelParamRange {
    lane: &'static str,
    min: f64,
    max: f64,
    unit: &'static str,
}

fn track_level_param_range(target: yeban_model::AutomationTarget) -> Option<TrackLevelParamRange> {
    match target {
        yeban_model::AutomationTarget::TrackVolume { .. } => Some(TrackLevelParamRange {
            lane: "TrackVolume",
            min: f64::from(yeban_model::automation::NOMINAL_GAIN_MIN_DB),
            max: f64::from(yeban_model::automation::NOMINAL_GAIN_MAX_DB),
            unit: " dB",
        }),
        yeban_model::AutomationTarget::TrackPan { .. } => Some(TrackLevelParamRange {
            lane: "TrackPan",
            min: -1.0,
            max: 1.0,
            unit: "",
        }),
        _ => None,
    }
}

/// T-FIX-1392 / T-FIX-2020840：音轨级参数值域校验。detail 与 error.data
/// 同设备参数口径披露 lane/min/max/received/currentValue；delta 拒绝时
/// field 指向 `delta` 并附带 requestedDelta，供恢复层生成修正增量模板。
fn validate_track_level_param(
    target: yeban_model::AutomationTarget,
    value: f32,
    requested_delta: Option<f32>,
    current_value: f32,
) -> Result<(), Fault> {
    let Some(range) = track_level_param_range(target) else {
        return Err(fault_json!(invalid_param,
            "音轨级参数缺少值域定义", "reason": "paramValueOutOfRange"));
    };
    let received = f64::from(value);
    let field = if requested_delta.is_some() {
        SET_PARAM_DELTA_FIELD
    } else {
        SET_PARAM_VALUE_FIELD
    };
    let arithmetic = requested_delta.map_or_else(String::new, |delta| {
        format!("（当前值 {current_value} + delta {delta}）")
    });
    if !value.is_finite() || !(range.min..=range.max).contains(&received) {
        let detail = if value.is_finite() {
            format!(
                "音轨级参数 `{}` 值 {received} 超出合法范围 {}..={}{}，实际收到 {received}{arithmetic}",
                range.lane, range.min, range.max, range.unit
            )
        } else {
            format!(
                "音轨级参数 `{}` 的目标值不是有限数（合法范围 {}..={}{}）{arithmetic}",
                range.lane, range.min, range.max, range.unit
            )
        };
        let mut fault = fault_json!(invalid_param, detail,
            "reason": "paramValueOutOfRange",
            "field": field,
            "lane": range.lane,
            "min": range.min,
            "max": range.max,
            "received": received,
            "value": received,
            "currentValue": f64::from(current_value));
        if let Some(delta) = requested_delta
            && let Fault::Domain {
                data: Some(Value::Object(data)),
                ..
            } = &mut fault
        {
            data.insert("requestedDelta".to_owned(), Value::from(f64::from(delta)));
        }
        return Err(fault);
    }
    Ok(())
}

/// 与 [`compile`] 的分工：`compile` 改**已存在**的片段（每条 `NoteOp` 一条 `Op`），
pub fn compile_create(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    clip_name: &str,
    ops: &[NoteOp],
) -> Result<Vec<Op>, Fault> {
    project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    if project.clip_pool.contains_key(clip_id) {
        return Err(
            fault_json!(conflict, format!("片段池里已经有身份 {clip_id}, `create: true` 不覆盖既有片段"), "clipId": clip_id.to_canonical_string(),
                "reason": "clipAlreadyExists",
                "hint": "把 `create` 去掉就是一次普通编辑; 要新建请换一个 `clipId`",),
        );
    }
    reject_cross_namespace_collision(project, None, *clip_id, "clipId", "clip", None)?;
    // T-FIX-2020346：create 批不做逐 op 模拟，setTrackName 同批同新名此前
    // 静默制造重名；与 compile 同口径按批后终态查重（互换合法）。
    validate_batch_final_uniqueness(project, ops)?;
    let mut notes: BTreeMap<EntityId, MidiNote> = BTreeMap::new();
    let mut metadata_ops = Vec::new();
    for (op_index, op) in ops.iter().enumerate() {
        match op {
            NoteOp::Add { note } => insert_new_note(&mut notes, (**note).clone(), op_index, None)?,
            NoteOp::AddChord { notes: batch } | NoteOp::AddNotes { notes: batch } => {
                if batch.is_empty() {
                    return Err(
                        fault_json!(invalid_param, "批量加音的音符数组为空".to_owned(), "reason": "emptyNoteBatch"),
                    );
                }
                for (note_index, note) in batch.iter().enumerate() {
                    insert_new_note(&mut notes, note.clone(), op_index, Some(note_index))?;
                }
            }
            NoteOp::SetTrackName { .. } | NoteOp::SetTrackColor { .. } => {
                metadata_ops.push(
                    compile_track_metadata_op(project, op)?
                        .expect("音轨元数据形态必须编译出一条 Op"),
                );
            }
            NoteOp::SetParam {
                lane,
                value,
                delta,
                track_id: op_track_id,
            } => {
                let target_track = op_track_id.unwrap_or(*track_id);
                let target = match lane {
                    StaticLane::TrackVolume => yeban_model::AutomationTarget::TrackVolume {
                        track_id: target_track,
                    },
                    StaticLane::TrackPan => yeban_model::AutomationTarget::TrackPan {
                        track_id: target_track,
                    },
                    StaticLane::DeviceParam { .. } => {
                        return Err(create_requires_add_ops_fault("setParam(DeviceParam)"));
                    }
                };
                project
                    .track(&target_track)
                    .map_err(|error| from_model("音轨查找", &error))?;
                let old_val = target
                    .static_value(project)
                    .map_err(|error| from_model("static value read", &error))?;
                let new_val = if *delta { old_val + *value } else { *value };
                validate_track_level_param(target, new_val, delta.then_some(*value), old_val)?;
                metadata_ops.push(Op::SetParam {
                    target,
                    old_val,
                    new_val,
                });
            }
            other => return Err(create_requires_add_ops_fault(other.kind_name())),
        }
    }
    let add_clip = Op::AddClip {
        clip: ClipPoolEntry {
            id: *clip_id,
            name: clip_name.to_owned(),
            content: ClipContent::Midi { notes },
        },
    };
    let mut compiled = vec![add_clip];
    compiled.extend(metadata_ops);
    Ok(compiled)
}

/// 一次**摆放**的确定性标签：`(片段身份, 音轨身份, 起始 tick)`。
#[must_use]
pub fn placement_label(clip_id: &str, track_id: &str, start_tick: u64) -> String {
    format!("midi-placement:{clip_id}:{track_id}:{start_tick}")
}

/// 默认派生出的摆放身份若已不在该 start 的旧摆占用（例如旧的被 move 到别处），
/// 自动铸一个全工程未占用的新 ULID；显式 `placementId` 冲突仍由调用方响亮拒绝。
/// 同轨同 id 且逐字段相同的幂等重放保留原 id，维持既有 `placementAlreadyExists` 口径。
pub(crate) fn ensure_default_placement_id_free(
    project: &YebanProjectV1,
    track_id: &EntityId,
    placement: &mut ClipPlacement,
    entity_ids: Option<&std::collections::HashSet<EntityId>>,
) {
    let exact_exists = project
        .tracks
        .get(track_id)
        .and_then(|track| track.clips.get(&placement.id))
        .is_some_and(|existing| *existing == *placement);
    if exact_exists {
        return;
    }
    let used = entity_id_used_with_index(project, placement.id, entity_ids);
    if !used {
        return;
    }
    loop {
        let fresh = EntityId::new();
        if !entity_id_used_with_index(project, fresh, entity_ids) {
            placement.id = fresh;
            return;
        }
    }
}

/// 同轨摆放区间重叠的**统一警告口径**（`add` / `move` / `swap` / `resize` 共用）。
/// 允许重叠摆放（音频交叉淡化等依赖它），但不静默：逐条给出 `placementOverlap` warning。
pub fn placement_overlap_warnings(
    project: &YebanProjectV1,
    updates: &[(EntityId, ClipPlacement)],
) -> Vec<Value> {
    let mut warnings = Vec::new();
    // T-FIX-2020510: every placement touched by this update set is represented
    // by its final update (or moved away); its pre-edit copy on the source
    // track must not linger as an overlap candidate. Without this, a
    // cross-track swap called with the pre-edit project reports phantom
    // same-start overlaps against the other placement's vacated slot.
    let touched_ids: Vec<EntityId> = updates.iter().map(|(_, placement)| placement.id).collect();
    for (track_id, updated) in updates {
        let Some(track) = project.tracks.get(track_id) else {
            continue;
        };
        let updated_end = updated.start_tick.saturating_add(updated.duration_ticks);
        let mut candidates: Vec<ClipPlacement> = track
            .clips
            .values()
            .copied()
            .filter(|placement| placement.id != updated.id && !touched_ids.contains(&placement.id))
            .collect();
        for (other_track, other_update) in updates {
            if other_track != track_id || other_update.id == updated.id {
                continue;
            }
            if let Some(slot) = candidates
                .iter_mut()
                .find(|placement| placement.id == other_update.id)
            {
                *slot = *other_update;
            } else {
                candidates.push(*other_update);
            }
        }
        for other in candidates {
            let other_end = other.start_tick.saturating_add(other.duration_ticks);
            if updated.start_tick >= other_end || other.start_tick >= updated_end {
                continue;
            }
            let other_also_updated = updates.iter().any(|(other_track, other_update)| {
                other_track == track_id && other_update.id == other.id
            });
            if other_also_updated
                && other.id.to_canonical_string() < updated.id.to_canonical_string()
            {
                continue;
            }
            let overlap_start = updated.start_tick.max(other.start_tick);
            let overlap_end = updated_end.min(other_end);
            warnings.push(serde_json::json!({
                "code": "placementOverlap",
                "severity": "warning",
                "blocking": false,
                "trackId": track_id.to_canonical_string(),
                "placementId": updated.id.to_canonical_string(),
                "otherPlacementId": other.id.to_canonical_string(),
                "otherClipId": other.clip_id.to_canonical_string(),
                "startTick": updated.start_tick,
                "endTick": updated_end,
                "otherStartTick": other.start_tick,
                "otherEndTick": other_end,
                "sameStart": updated.start_tick == other.start_tick,
                "overlapStartTick": overlap_start,
                "overlapEndTick": overlap_end,
                "message": format!(
                    "同一音轨 {track_id} 上摆放 {} [{}, {}) 与摆放 {} [{}, {}) 区间重叠 [{}, {}){}；摆放重叠被允许（渲染会叠加/交叉淡化），如非预期请调整 startTick",
                    updated.id,
                    updated.start_tick,
                    updated_end,
                    other.id,
                    other.start_tick,
                    other_end,
                    overlap_start,
                    overlap_end,
                    if updated.start_tick == other.start_tick { "（同 start）" } else { "" }
                ),
            }));
        }
    }
    warnings
}

/// 解析 `arguments.placement`，按 `placement.kind` 分发到三种**摆放编辑**。
pub fn parse_placement_edit(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    arguments: &Map<String, Value>,
    entity_ids: Option<&std::collections::HashSet<EntityId>>,
) -> Result<Option<PlacementEdit>, Fault> {
    parse_placement_edit_with_locale(
        project,
        track_id,
        clip_id,
        arguments,
        entity_ids,
        Locale::default(),
    )
}

/// 同 [`parse_placement_edit`]，批量 move 空数组类错误按会话语言。
pub fn parse_placement_edit_with_locale(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    arguments: &Map<String, Value>,
    entity_ids: Option<&std::collections::HashSet<EntityId>>,
    locale: Locale,
) -> Result<Option<PlacementEdit>, Fault> {
    let raw = some_or_return!(arguments.get(PLACEMENT_FIELD), Ok(None));
    let object = raw.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{PLACEMENT_FIELD}` 必须是对象, 实际收到 {raw}"))
    })?;
    let kind = match object.get(PLACEMENT_KIND_FIELD) {
        None => PLACEMENT_KIND_ADD,
        Some(value) => value.as_str().ok_or_else(|| {
            fault_json!(invalid_param, format!(
                    "`{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}` 必须是字符串, 实际收到 {value}"
                ), "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}"),
                    "supportedPlacementKinds": PLACEMENT_KINDS,)
        })?,
    };
    match kind {
        PLACEMENT_KIND_ADD => Ok(parse_placement(
            project, track_id, clip_id, arguments, entity_ids,
        )?
        .map(PlacementEdit::Add)),
        PLACEMENT_KIND_MOVE => parse_placement_move(project, track_id, clip_id, object, locale),
        PLACEMENT_KIND_SWAP => {
            reject_placement_fields(object, PLACEMENT_SWAP_FIELDS, PLACEMENT_KIND_SWAP)?;
            let placement_id = require_placement_id(object, PLACEMENT_KIND_SWAP)?;
            let other_raw = object.get("otherPlacementId").ok_or_else(|| {
                fault_json!(invalid_param, format!(
                        "`{PLACEMENT_FIELD}` 的 `{PLACEMENT_KIND_SWAP}` 形态必须给出 `otherPlacementId`"
                    ), "reason": "swapRequiresOtherPlacementId",
                    "field": format!("{PLACEMENT_FIELD}.otherPlacementId"),
                    "placementKind": PLACEMENT_KIND_SWAP,)
            })?;
            let other_text = other_raw.as_str().ok_or_else(|| {
                Fault::invalid_param_msg("`placement.otherPlacementId` 必须是 26 字符 ULID 字符串")
            })?;
            let other_placement_id = EntityId::from_str(other_text).map_err(|error| {
                Fault::invalid_param_msg(format!(
                    "`placement.otherPlacementId` 不是合法 ULID: {error}"
                ))
            })?;
            if other_placement_id == placement_id {
                return Err(fault_json!(invalid_param, format!(
                        "交换摆放需要两条不同的摆放身份, 两次都是 {placement_id}"
                    ), "reason": "swapPlacementSameId",
                    "placementKind": PLACEMENT_KIND_SWAP,
                    "placementId": placement_id.to_canonical_string(),
                    "hint": "`otherPlacementId` 必须指向另一条摆放",));
            }
            let found = existing_placement(
                project,
                track_id,
                &placement_id,
                clip_id,
                PLACEMENT_KIND_SWAP,
            )?;
            let Some((other_track_id, other)) =
                find_placement_any_track(project, &other_placement_id)?
            else {
                return Err(fault_json!(entity_not_found, format!(
                        "全工程未找到要交换的摆放 {other_placement_id}"
                    ), "reason": "swapOtherPlacementNotFound",
                    "placementKind": PLACEMENT_KIND_SWAP,
                    "placementId": placement_id.to_canonical_string(),
                    "otherPlacementId": other_placement_id.to_canonical_string(),
                    "hint": "用 `yeban_query_project` 核对两条已有摆放的 `tracks[].clips` id",));
            };
            if *track_id == other_track_id && found.start_tick == other.start_tick {
                return Err(fault_json!(conflict, format!(
                        "两条摆放 {placement_id} 与 {other_placement_id} 都在音轨 {track_id} 的 tick {}, 交换没有改动",
                        found.start_tick
                    ), "reason": "swapPlacementNoChange",
                    "placementKind": PLACEMENT_KIND_SWAP,
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement_id.to_canonical_string(),
                    "otherPlacementId": other_placement_id.to_canonical_string(),
                    "startTick": found.start_tick,));
            }
            Ok(Some(PlacementEdit::Swap {
                placement_id,
                other_placement_id,
                other_track_id,
                previous_start_tick: found.start_tick,
                other_previous_start_tick: other.start_tick,
            }))
        }
        PLACEMENT_KIND_REMOVE => {
            reject_placement_fields(object, PLACEMENT_REMOVE_FIELDS, PLACEMENT_KIND_REMOVE)?;
            if object.contains_key(PLACEMENT_IDS_FIELD) {
                if object.contains_key("placementId") {
                    return Err(fault_json!(invalid_param, format!(
                            "`{PLACEMENT_FIELD}` 的 `remove` 形态不能同时给 `placementId` 与 `{PLACEMENT_IDS_FIELD}`"
                        ), "reason": "placementIdAndPlacementIdsConflict",
                            "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}"),
                            "placementKind": PLACEMENT_KIND_REMOVE,
                            "removedCount": 0_usize,
                            "stateChanged": false,
                            "hint": "单条用 `placementId`；批量用 `placementIds`",));
                }
                let removals = resolve_batch_remove(project, object, track_id, clip_id, locale)?;
                return Ok(Some(PlacementEdit::Remove { removals }));
            }
            let placement_id = require_placement_id(object, PLACEMENT_KIND_REMOVE)?;
            let found = existing_placement(
                project,
                track_id,
                &placement_id,
                clip_id,
                PLACEMENT_KIND_REMOVE,
            )?;
            Ok(Some(PlacementEdit::Remove {
                removals: vec![PlacementRemoval {
                    track_id: *track_id,
                    placement_id,
                    previous_placement: found,
                }],
            }))
        }
        PLACEMENT_KIND_RESIZE => {
            reject_placement_fields(object, PLACEMENT_RESIZE_FIELDS, PLACEMENT_KIND_RESIZE)?;
            let placement_id = require_placement_id(object, PLACEMENT_KIND_RESIZE)?;
            let new_duration_ticks = some_or_return!(
                read_optional_u64(object, "durationTicks")?,
                Err(fault_json!(invalid_param, format!(
                        "`{PLACEMENT_FIELD}` 的 `{PLACEMENT_KIND_RESIZE}` 形态必须给出 `durationTicks`"
                    ), "reason": "placementDurationTicksRequired",
                        "field": "placement.durationTicks",
                        "placementKind": PLACEMENT_KIND_RESIZE,))
            );
            if new_duration_ticks == 0 {
                return Err(
                    fault_json!(invalid_param, "摆放时长 `durationTicks` 必须 ≥ 1".to_owned(), "reason": "zeroPlacementDuration",
                        "field": "placement.durationTicks",
                        "value": new_duration_ticks,),
                );
            }
            let found = existing_placement(
                project,
                track_id,
                &placement_id,
                clip_id,
                PLACEMENT_KIND_RESIZE,
            )?;
            Ok(Some(PlacementEdit::Resize {
                placement_id,
                old_duration_ticks: found.duration_ticks,
                new_duration_ticks,
            }))
        }
        PLACEMENT_KIND_SOURCE_START => {
            reject_placement_fields(
                object,
                &PLACEMENT_SOURCE_START_FIELDS,
                PLACEMENT_KIND_SOURCE_START,
            )?;
            let placement_id = require_placement_id(object, PLACEMENT_KIND_SOURCE_START)?;
            let source_start_samples = some_or_return!(
                read_optional_u64(object, SOURCE_START_SAMPLES_FIELD)?,
                Err(fault_json!(invalid_param, format!(
                        "`{PLACEMENT_FIELD}` 的 `{PLACEMENT_KIND_SOURCE_START}` 形态必须给出                          `{SOURCE_START_SAMPLES_FIELD}` (素材内起点, 帧)"
                    ), "reason": "sourceStartRequired",
                        "field": format!("{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}"),
                        "placementKind": PLACEMENT_KIND_SOURCE_START,))
            );
            let found = existing_placement(
                project,
                track_id,
                &placement_id,
                clip_id,
                PLACEMENT_KIND_SOURCE_START,
            )?;
            let audio = project
                .clip_pool
                .get(clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }));
            if !audio {
                return Err(fault_json!(invalid_param, format!(
                        "`{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}` 只对音频片段有意义;                          片段 {clip_id} 不是音频"
                    ), "reason": "sourceStartNotAudio",
                        "field": format!("{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}"),
                        "clipId": clip_id.to_canonical_string(),
                        "placementKind": PLACEMENT_KIND_SOURCE_START,));
            }
            if found.source_start_samples == Some(source_start_samples) {
                return Err(fault_json!(conflict, format!(
                        "摆放 {placement_id} 的素材内起点已经是 {source_start_samples}, 没有可提交的改动"
                    ), "reason": "placementAlreadyAtSourceStart",
                        "placementKind": PLACEMENT_KIND_SOURCE_START,
                        "trackId": track_id.to_canonical_string(),
                        "placementId": placement_id.to_canonical_string(),
                        "sourceStartSamples": source_start_samples,));
            }
            Ok(Some(PlacementEdit::SourceStart {
                placement_id,
                previous_placement: found,
                source_start_samples,
            }))
        }
        other => Err(
            fault_json!(invalid_param, format!("`{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}` 不支持 `{other}`"), "reason": "unknownPlacementKind",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}"),
                "value": other,
                "supportedPlacementKinds": PLACEMENT_KINDS,
                "hint": "缺省 `kind` 等价于 `add`; 未知形态响亮拒绝, 不静默按 add 处理",),
        ),
    }
}

/// 这次 `placement` 是否自带寻址（move 的 `placementIds` / `deltaTick` /
/// 纯跨轨 `trackId` 形态，或 remove 的 `placementIds` 批量形态）：
/// 这种形态按全工程唯一 `placementId` 定位，不需要信封 `clipId`/`trackId`
/// （给了仍须命中选中摆放，见批量信封校验）。单条绝对 move
/// （`placementId` + `startTick`，可带目标 `trackId`）保持旧口径读信封。
#[must_use]
pub fn placement_edit_is_delta_move(arguments: &Map<String, Value>) -> bool {
    let Some(object) = arguments.get(PLACEMENT_FIELD).and_then(Value::as_object) else {
        return false;
    };
    let kind = object.get(PLACEMENT_KIND_FIELD).and_then(Value::as_str);
    match kind {
        Some(PLACEMENT_KIND_MOVE) => {
            object.contains_key(PLACEMENT_IDS_FIELD)
                || object.contains_key(PLACEMENT_DELTA_TICK_FIELD)
                || (object.contains_key(PLACEMENT_TARGET_TRACK_FIELD)
                    && !object.contains_key("startTick"))
        }
        Some(PLACEMENT_KIND_REMOVE) => object.contains_key(PLACEMENT_IDS_FIELD),
        _ => false,
    }
}

/// 解析 `placement:{kind:"move", ...}`：单条绝对目标、批量 `placementIds`、
/// 单条 `placementId`+`deltaTick`，以及任一形态带目标 `trackId` 的跨轨移动
/// （纯跨轨时 `deltaTick`/`startTick` 可省，起点保持不变）。
/// 批量/单条 delta 共享同一套逐条校验与错误口径。
fn parse_placement_move(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    object: &Map<String, Value>,
    locale: Locale,
) -> Result<Option<PlacementEdit>, Fault> {
    if object.contains_key(PLACEMENT_IDS_FIELD) {
        if object.contains_key("placementId") {
            return Err(fault_json!(invalid_param, format!(
                    "`{PLACEMENT_FIELD}` 的 `move` 形态不能同时给 `placementId` 与 `{PLACEMENT_IDS_FIELD}`"
                ), "reason": "placementIdAndPlacementIdsConflict",
                    "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}"),
                    "placementKind": PLACEMENT_KIND_MOVE,
                    "movedCount": 0_usize,
                    "stateChanged": false,
                    "hint": "单条用 `placementId` + `startTick`；批量用 `placementIds` + `deltaTick`（跨轨再加目标 `trackId`）",));
        }
        reject_placement_fields(object, PLACEMENT_BATCH_MOVE_FIELDS, PLACEMENT_KIND_MOVE)?;
        let target_track = parse_move_target_track(project, object)?;
        let delta_tick =
            read_delta_tick(object, PLACEMENT_BATCH_MOVE_FIELDS, target_track.is_some())?;
        let moves = resolve_batch_move(
            project,
            object,
            track_id,
            clip_id,
            delta_tick,
            target_track,
            locale,
        )?;
        reject_no_change_moves(&moves, delta_tick)?;
        return Ok(Some(PlacementEdit::MoveBatch { moves, delta_tick }));
    }
    if object.contains_key(PLACEMENT_DELTA_TICK_FIELD) {
        reject_placement_fields(
            object,
            PLACEMENT_SINGLE_DELTA_MOVE_FIELDS,
            PLACEMENT_KIND_MOVE,
        )?;
        let target_track = parse_move_target_track(project, object)?;
        let placement_id = require_placement_id(object, PLACEMENT_KIND_MOVE)?;
        let delta_tick = read_delta_tick(
            object,
            PLACEMENT_SINGLE_DELTA_MOVE_FIELDS,
            target_track.is_some(),
        )?;
        let one = resolve_one_move(
            project,
            track_id,
            clip_id,
            placement_id,
            delta_tick,
            target_track,
            None,
        )?;
        reject_no_change_moves(std::slice::from_ref(&one), delta_tick)?;
        return Ok(Some(PlacementEdit::MoveBatch {
            moves: vec![one],
            delta_tick,
        }));
    }
    reject_placement_fields(object, PLACEMENT_MOVE_FIELDS, PLACEMENT_KIND_MOVE)?;
    let target_track = parse_move_target_track(project, object)?;
    let placement_id = require_placement_id(object, PLACEMENT_KIND_MOVE)?;
    let Some(new_start_tick) = read_optional_u64(object, "startTick")? else {
        // 纯跨轨单条：只有 placementId + 目标 trackId，起点保持不变。
        let Some(target_track) = target_track else {
            return Err(fault_json!(invalid_param, format!(
                    "`{PLACEMENT_FIELD}` 的 `{PLACEMENT_KIND_MOVE}` 形态必须给出 `startTick`（目标起点）、\
                     `{PLACEMENT_DELTA_TICK_FIELD}`（相对位移）或目标 `trackId`（跨轨移动）"
                ), "reason": "moveRequiresStartTick",
                    "field": format!("{PLACEMENT_FIELD}.startTick"),
                    "placementKind": PLACEMENT_KIND_MOVE,
                    "movedCount": 0_usize,
                    "stateChanged": false,
                    "hint": "单条绝对用 `placementId` + `startTick`；批量用 `placementIds` + `deltaTick`；跨轨加目标 `trackId`",));
        };
        let one = resolve_one_move(
            project,
            track_id,
            clip_id,
            placement_id,
            0,
            Some(target_track),
            None,
        )?;
        reject_no_change_moves(std::slice::from_ref(&one), 0)?;
        return Ok(Some(PlacementEdit::MoveBatch {
            moves: vec![one],
            delta_tick: 0,
        }));
    };
    let found = existing_placement(
        project,
        track_id,
        &placement_id,
        clip_id,
        PLACEMENT_KIND_MOVE,
    )?;
    let target_track_id = target_track.unwrap_or(*track_id);
    if found.start_tick == new_start_tick && target_track_id == *track_id {
        return Err(
            fault_json!(conflict, format!("摆放 {placement_id} 的起点已经是 {new_start_tick}, 没有可提交的改动"), "reason": "placementAlreadyAtStartTick",
                "placementKind": PLACEMENT_KIND_MOVE,
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "startTick": new_start_tick,
                "movedCount": 0_usize,
                "stateChanged": false,
                "hint": "幂等重放请用 `idempotencyKey`; 要挪到别处就给不同的 `startTick` 或目标 `trackId`",),
        );
    }
    Ok(Some(PlacementEdit::Move {
        placement_id,
        previous_start_tick: found.start_tick,
        new_start_tick,
        target_track_id,
    }))
}

/// 读 move 的目标 `trackId`（可选）：给了就必须是合法 ULID、工程里存在的
/// 内容轨；不存在/主总线/AuxReturn 整批响亮拒绝，不部分落盘。
fn parse_move_target_track(
    project: &YebanProjectV1,
    object: &Map<String, Value>,
) -> Result<Option<EntityId>, Fault> {
    let Some(value) = object.get(PLACEMENT_TARGET_TRACK_FIELD) else {
        return Ok(None);
    };
    let invalid = |message: String| {
        fault_json!(invalid_param, message, "reason": "invalidPlacementTrackId",
            "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}"),
            "placementKind": PLACEMENT_KIND_MOVE,
            "movedCount": 0_usize,
            "movedPlacementCount": 0_usize,
            "stateChanged": false,
            "hint": "目标 `trackId` 必须是 `yeban_query_project` 的 `tracks` 报出的音轨 ULID；整批全部未移动",
            "nextStep": { "action": "目标 `trackId` 必须是 `yeban_query_project` 的 `tracks` 报出的音轨 ULID；整批全部未移动" })
    };
    let text = value.as_str().ok_or_else(|| {
        invalid(format!(
            "`{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}` 必须是字符串, 实际收到 {value}"
        ))
    })?;
    let target = EntityId::from_str(text).map_err(|error| {
        invalid(format!(
            "`{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}` 不是合法 ULID: {error}"
        ))
    })?;
    let Some(track) = project.tracks.get(&target) else {
        return Err(fault_json!(entity_not_found, format!(
                "目标音轨 {target} 不存在，跨轨 move 整批全部未移动"
            ), "reason": "placementTargetTrackNotFound",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}"),
                "placementKind": PLACEMENT_KIND_MOVE,
                "trackId": target.to_canonical_string(),
                "targetTrackId": target.to_canonical_string(),
                "movedCount": 0_usize,
                "movedPlacementCount": 0_usize,
                "stateChanged": false,
                "hint": "用 `yeban_query_project` 核对 `tracks` 的实际音轨 id 后重试；整批原子校验，不会只移动其中几条",
                "nextStep": { "action": "用 `yeban_query_project` 核对 `tracks` 的实际音轨 id 后重试；整批原子校验，不会只移动其中几条" }));
    };
    reject_non_content_placement_target(project, target, track)?;
    Ok(Some(target))
}

/// 整批无改动（位移 0 且每条目标轨 = 原轨）响亮拒绝，不建空提交。
fn reject_no_change_moves(moves: &[PlacementMove], delta_tick: i64) -> Result<(), Fault> {
    if delta_tick == 0
        && moves
            .iter()
            .all(|item| item.target_track_id == item.track_id)
    {
        return Err(fault_json!(conflict, format!(
                "本次 move 不改变任何摆放（deltaTick=0 且目标轨与原轨相同，{} 条），拒绝无改动提交",
                moves.len()
            ), "reason": "placementMoveNoChange",
                "placementKind": PLACEMENT_KIND_MOVE,
                "deltaTick": 0_i64,
                "affectedIdCount": moves.len(),
                "movedCount": 0_usize,
                "movedPlacementCount": 0_usize,
                "stateChanged": false,
                "hint": "给非零 `deltaTick`，或把目标 `trackId` 换成摆放当前不在的音轨"));
    }
    Ok(())
}

/// 读 `placement.deltaTick`（有符号整数）。带目标 `trackId` 时可省（纯跨轨，
/// 记 0）且 0 合法；不带目标轨时必填且 0 响亮拒绝（不移动任何摆放）。
fn read_delta_tick(
    object: &Map<String, Value>,
    allowed: &[&str],
    has_target_track: bool,
) -> Result<i64, Fault> {
    let Some(value) = object.get(PLACEMENT_DELTA_TICK_FIELD) else {
        if has_target_track {
            return Ok(0);
        }
        return Err(fault_json!(invalid_param, format!(
                "`{PLACEMENT_FIELD}` 的 `move` 批量形态必须给出 `{PLACEMENT_DELTA_TICK_FIELD}` \
                 (所有摆放共用的相对位移, tick, 可为负)，或目标 `trackId`（纯跨轨移动）"
            ), "reason": "placementDeltaTickRequired",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_DELTA_TICK_FIELD}"),
                "placementKind": PLACEMENT_KIND_MOVE,
                "supportedPlacementFields": allowed,
                "movedCount": 0_usize,
                "stateChanged": false,
                "hint": "批量相对位移给 `deltaTick`；只换轨给目标 `trackId`"));
    };
    let Some(delta_tick) = value.as_i64() else {
        return Err(fault_json!(invalid_param, format!(
                "`{PLACEMENT_FIELD}.{PLACEMENT_DELTA_TICK_FIELD}` 必须是有符号整数, 实际收到 {value}"
            ), "reason": "invalidPlacementDeltaTick",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_DELTA_TICK_FIELD}"),
                "value": value,
                "movedCount": 0_usize,
                "stateChanged": false,
                "hint": "deltaTick 写整数 tick（可为负）；整批全部未移动"));
    };
    if delta_tick == 0 && !has_target_track {
        return Err(fault_json!(conflict, format!(
                "`{PLACEMENT_FIELD}.{PLACEMENT_DELTA_TICK_FIELD}` = 0 不会移动任何摆放, 拒绝无改动提交"
            ), "reason": "placementMoveDeltaZero",
                "placementKind": PLACEMENT_KIND_MOVE,
                "deltaTick": 0_i64,
                "movedCount": 0_usize,
                "movedPlacementCount": 0_usize,
                "stateChanged": false,
                "hint": "给非零 deltaTick，或加目标 `trackId` 做跨轨移动"));
    }
    Ok(delta_tick)
}

/// 批量形态错误回执的零计数键（move / remove 各自口径，恒带 `stateChanged: false`）。
fn batch_zero_counts(kind: &str) -> Value {
    if kind == PLACEMENT_KIND_REMOVE {
        serde_json::json!({
            "removedCount": 0_usize,
            "removedPlacementCount": 0_usize,
            "stateChanged": false,
        })
    } else {
        serde_json::json!({
            "movedCount": 0_usize,
            "movedPlacementCount": 0_usize,
            "stateChanged": false,
        })
    }
}

/// 把零计数键并入错误 `data`（批量整批拒绝的统一披露）。
fn with_batch_counts(kind: &str, mut data: Value) -> Value {
    if let Some(object) = data.as_object_mut() {
        if let Some(counts) = batch_zero_counts(kind).as_object().cloned() {
            object.extend(counts);
        }
        // detail/nextStep 同文披露：hint 即下一步动作，不让调用方猜恢复路径。
        if !object.contains_key("nextStep")
            && let Some(hint) = object
                .get("hint")
                .and_then(Value::as_str)
                .map(str::to_owned)
        {
            object.insert("nextStep".to_owned(), serde_json::json!({ "action": hint }));
        }
    }
    data
}

/// 解析批量 `placementIds` 身份列表（move / remove 共用）：非数组、空、
/// 超上限、非 ULID、重复一律整批响亮拒绝并点名，不静默忽略/钳位。
fn parse_placement_ids(
    object: &Map<String, Value>,
    locale: Locale,
    kind: &str,
) -> Result<Vec<EntityId>, Fault> {
    let verb = if kind == PLACEMENT_KIND_REMOVE {
        "删除"
    } else {
        "移动"
    };
    let raw_ids = object
        .get(PLACEMENT_IDS_FIELD)
        .expect("调用方已确认 placementIds 在场");
    let Some(items) = raw_ids.as_array() else {
        // T-FIX-2021086: 畸形值回显有界（与标量 placementId 同口径），
        // 超长输入不得无界放大错误回执。
        let echoed = bounded_value_echo(raw_ids);
        let message = if kind == PLACEMENT_KIND_REMOVE {
            format!("`{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}` 必须是字符串数组，实际收到 {echoed}")
        } else {
            locale.render(Msg::PlacementIdsNotArray, &[&echoed])
        };
        return Err(Fault::invalid_param(
            message,
            with_batch_counts(
                kind,
                serde_json::json!({
                    "reason": "invalidPlacementIds",
                    "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}"),
                    "placementKind": kind,
                    "value": bounded_echo_value(raw_ids),
                    "hint": "placementIds 写摆放 ULID 字符串数组；整批全部未执行",
                }),
            ),
        ));
    };
    if items.is_empty() {
        let message = if kind == PLACEMENT_KIND_REMOVE {
            format!(
                "`{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}` 不能为空数组（批量 remove 至少 1 条）"
            )
        } else {
            locale.render(Msg::PlacementIdsEmpty, &[])
        };
        return Err(Fault::invalid_param(
            message,
            with_batch_counts(
                kind,
                serde_json::json!({
                    "reason": "emptyPlacementIds",
                    "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}"),
                    "placementKind": kind,
                    "hint": "placementIds 至少给一条已有摆放 id；整批全部未执行",
                }),
            ),
        ));
    }
    if items.len() > MAX_BATCH_IDS {
        return Err(Fault::invalid_param(
            format!(
                "批量 {kind} 的 `placementIds` 有 {} 项，超过批量上限 {MAX_BATCH_IDS}；请分批{verb}（整批全部未{verb}）",
                items.len()
            ),
            with_batch_counts(
                kind,
                serde_json::json!({
                    "reason": "batchTooLarge",
                    "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}"),
                    "placementKind": kind,
                    "affectedIdCount": items.len(),
                    "maxBatchIds": MAX_BATCH_IDS,
                    "hint": "把选区拆成每批至多 1024 条 placementIds 分别调用",
                }),
            ),
        ));
    }
    let total = items.len();
    let mut seen: BTreeMap<EntityId, usize> = BTreeMap::new();
    let mut ids = Vec::with_capacity(total);
    for (index, item) in items.iter().enumerate() {
        let text = item.as_str().ok_or_else(|| {
            Fault::invalid_param(
                format!(
                    "`{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}[{index}]` 必须是 ULID 字符串, 实际收到 {}",
                    bounded_value_echo(item)
                ),
                with_batch_counts(
                    kind,
                    serde_json::json!({
                        "reason": "invalidPlacementId",
                        "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}[{index}]"),
                        "placementKind": kind,
                        "batchIndex": index,
                        "index": index,
                        "value": bounded_echo_value(item),
                        "hint": "placementIds 每项写已有摆放的 ULID 字符串；整批全部未执行",
                    }),
                ),
            )
        })?;
        let placement_id = EntityId::from_str(text).map_err(|error| {
            // T-FIX-2021086: 与标量 placementId 共用 bounded_echo 截断，
            // message 与 data.placementId 均有界（下游 detail/nextStep
            // 由此派生，一并有界）；短非法 id 文案不变。
            let echoed = bounded_echo(text);
            Fault::invalid_param(
                format!(
                    "批量 {kind} 第 {index} 个 placementId `{echoed}` 不是合法 ULID: {error}；整批 {total} 条全部未{verb}"
                ),
                with_batch_counts(
                    kind,
                    serde_json::json!({
                        "reason": "invalidPlacementId",
                        "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}[{index}]"),
                        "placementKind": kind,
                        "batchIndex": index,
                        "index": index,
                        "placementId": echoed,
                        "affectedIdCount": total,
                        "hint": "用 `yeban_query_project` 核对 tracks[].clips 的实际 placementId；整批全部未执行",
                    }),
                ),
            )
        })?;
        if let Some(first_index) = seen.insert(placement_id, index) {
            return Err(Fault::invalid_param(
                format!(
                    "批量 {kind} 的 `placementIds` 在第 {first_index} 与第 {index} 项重复引用摆放 {placement_id}；整批 {total} 条全部未{verb}"
                ),
                with_batch_counts(
                    kind,
                    serde_json::json!({
                        "reason": "duplicatePlacementIdInBatch",
                        "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}[{index}]"),
                        "placementKind": kind,
                        "batchIndex": index,
                        "index": index,
                        "firstIndex": first_index,
                        "placementId": placement_id.to_canonical_string(),
                        "affectedIdCount": total,
                        "hint": "placementIds 里每条摆放只写一次；整批全部未执行",
                    }),
                ),
            ));
        }
        ids.push(placement_id);
    }
    Ok(ids)
}

/// 批量选区的顶层信封校验（move / remove 共用）：顶层 `trackId` / `clipId`
/// 只是可选信封，选区可跨轨/跨片段；给了就必须至少命中一条选中摆放，
/// 完全不沾边整批响亮拒绝。`entries` 为逐条 `(placementId, 实际轨, 引用片段)`。
fn reject_batch_envelope_mismatch(
    kind: &str,
    track_id: &EntityId,
    clip_id: &EntityId,
    entries: &[(EntityId, EntityId, EntityId)],
    extra: Value,
) -> Result<(), Fault> {
    let verb = if kind == PLACEMENT_KIND_REMOVE {
        "删除"
    } else {
        "移动"
    };
    let total = entries.len();
    let first = entries.first().expect("批量至少一条");
    let single = (total == 1).then_some(first);
    let merge_extra = |mut data: Value| {
        if let (Some(object), Some(extra)) = (data.as_object_mut(), extra.as_object()) {
            object.extend(extra.clone());
        }
        with_batch_counts(kind, data)
    };
    if !track_id.is_nil() && !entries.iter().any(|(_, track, _)| track == track_id) {
        return Err(Fault::entity_not_found(
            format!(
                "顶层 `trackId` {track_id} 不在选中的 {total} 条摆放所在音轨中（例如摆放 {} 实际位于音轨 {}）；整批全部未{verb}",
                first.0, first.1
            ),
            merge_extra(serde_json::json!({
                "reason": "placementNotFound",
                "placementKind": kind,
                "trackId": track_id.to_canonical_string(),
                "placementId": single.map(|item| item.0.to_canonical_string()),
                "actualTrackId": single.map(|item| item.1.to_canonical_string()),
                "batchIndex": single.map(|_| 0_usize),
                "index": single.map(|_| 0_usize),
                "affectedIdCount": total,
                "hint": format!("批量 {kind} 按全工程唯一 placementId 定位；跨轨选区可省略顶层 `trackId`"),
            })),
        ));
    }
    if !clip_id.is_nil() && !entries.iter().any(|(_, _, clip)| clip == clip_id) {
        return Err(Fault::invalid_param(
            format!(
                "顶层 `clipId` {clip_id} 不在选中的 {total} 条摆放引用片段中（例如摆放 {} 引用片段 {}）；整批全部未{verb}",
                first.0, first.2
            ),
            merge_extra(serde_json::json!({
                "reason": "placementClipMismatch",
                "placementKind": kind,
                "clipId": clip_id.to_canonical_string(),
                "placementClipId": single.map(|item| item.2.to_canonical_string()),
                "placementId": single.map(|item| item.0.to_canonical_string()),
                "trackId": single.map(|item| item.1.to_canonical_string()),
                "batchIndex": single.map(|_| 0_usize),
                "index": single.map(|_| 0_usize),
                "affectedIdCount": total,
                "hint": format!("批量 {kind} 按全工程唯一 placementId 定位；跨片段选区可省略顶层 `clipId`"),
            })),
        ));
    }
    Ok(())
}

/// 解析批量 move：对整组逐条预检（身份、重复、目标轨、时间轴边界），
/// 任一失败整批拒绝且点名；不扫描/克隆整个工程。
fn resolve_batch_move(
    project: &YebanProjectV1,
    object: &Map<String, Value>,
    track_id: &EntityId,
    clip_id: &EntityId,
    delta_tick: i64,
    target_track: Option<EntityId>,
    locale: Locale,
) -> Result<Vec<PlacementMove>, Fault> {
    let ids = parse_placement_ids(object, locale, PLACEMENT_KIND_MOVE)?;
    let total = ids.len();
    let mut moves = Vec::with_capacity(total);
    let mut entries = Vec::with_capacity(total);
    for (index, placement_id) in ids.into_iter().enumerate() {
        let one = resolve_one_move(
            project,
            &EntityId::default(),
            &EntityId::default(),
            placement_id,
            delta_tick,
            target_track,
            Some((index, total)),
        )?;
        let clip = project
            .tracks
            .get(&one.track_id)
            .and_then(|track| track.clips.get(&one.placement_id))
            .map_or_else(EntityId::default, |placement| placement.clip_id);
        entries.push((one.placement_id, one.track_id, clip));
        moves.push(one);
    }
    reject_batch_envelope_mismatch(
        PLACEMENT_KIND_MOVE,
        track_id,
        clip_id,
        &entries,
        serde_json::json!({ "deltaTick": delta_tick }),
    )?;
    Ok(moves)
}

/// 解析批量 remove：对整组逐条预检（身份、重复、存在性、信封），
/// 任一失败整批拒绝且点名，一条都不删。
fn resolve_batch_remove(
    project: &YebanProjectV1,
    object: &Map<String, Value>,
    track_id: &EntityId,
    clip_id: &EntityId,
    locale: Locale,
) -> Result<Vec<PlacementRemoval>, Fault> {
    let ids = parse_placement_ids(object, locale, PLACEMENT_KIND_REMOVE)?;
    let total = ids.len();
    let mut removals = Vec::with_capacity(total);
    let mut entries = Vec::with_capacity(total);
    for (index, placement_id) in ids.into_iter().enumerate() {
        let Some((actual_track_id, found)) = find_placement_any_track(project, &placement_id)?
        else {
            return Err(Fault::entity_not_found(
                format!("找不到摆放 {placement_id}（全工程未找到）；整批 {total} 条全部未删除"),
                with_batch_counts(
                    PLACEMENT_KIND_REMOVE,
                    serde_json::json!({
                        "reason": "placementNotFound",
                        "placementKind": PLACEMENT_KIND_REMOVE,
                        "placementId": placement_id.to_canonical_string(),
                        "batchIndex": index,
                        "index": index,
                        "affectedIdCount": total,
                        "hint": "用 `yeban_query_project` 核对 tracks[].clips 的实际 placementId；整批原子校验，不会只删除其中几条",
                    }),
                ),
            ));
        };
        entries.push((placement_id, actual_track_id, found.clip_id));
        removals.push(PlacementRemoval {
            track_id: actual_track_id,
            placement_id,
            previous_placement: found,
        });
    }
    reject_batch_envelope_mismatch(
        PLACEMENT_KIND_REMOVE,
        track_id,
        clip_id,
        &entries,
        Value::Null,
    )?;
    // 冻结预检汇总全部阻挡项（ISS-MYC8W4B4-BE4A91）：模型层只报首个
    // FrozenTrack 的内部 trackId，调用方无从知道选区里哪些 placementId
    // 落在哪些冻结轨上；这里整批原子拒绝并逐条点名。
    let blockers: Vec<Value> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, (placement_id, actual_track_id, _))| {
            let track = project.tracks.get(actual_track_id)?;
            track.is_frozen().then(|| {
                serde_json::json!({
                    "placementId": placement_id.to_canonical_string(),
                    "trackId": actual_track_id.to_canonical_string(),
                    "trackName": track.name,
                    "batchIndex": index,
                    "index": index,
                })
            })
        })
        .collect();
    if !blockers.is_empty() {
        let blocking_track_count = blockers
            .iter()
            .filter_map(|blocker| blocker["trackId"].as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        let summary = blockers
            .iter()
            .map(|blocker| {
                format!(
                    "摆放 {} 位于冻结音轨「{}」({})",
                    blocker["placementId"].as_str().unwrap_or_default(),
                    blocker["trackName"].as_str().unwrap_or_default(),
                    blocker["trackId"].as_str().unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>()
            .join("；");
        let blocker_count = blockers.len();
        let first = blockers[0].clone();
        return Err(Fault::conflict(
            format!(
                "批量 remove 的 `placementIds` 中有 {} 条位于 {} 条冻结音轨，整批 {total} 条全部未删除：{summary}；请先解冻这些音轨，或把这些 placementId 移出选区后重试",
                blockers.len(),
                blocking_track_count,
            ),
            with_batch_counts(
                PLACEMENT_KIND_REMOVE,
                serde_json::json!({
                    "reason": "frozenTrackBlockers",
                    "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_IDS_FIELD}"),
                    "placementKind": PLACEMENT_KIND_REMOVE,
                    "placementId": first["placementId"],
                    "trackId": first["trackId"],
                    "trackName": first["trackName"],
                    "batchIndex": first["batchIndex"],
                    "index": first["index"],
                    "blockers": blockers,
                    "blockerCount": blocker_count,
                    "blockingTrackCount": blocking_track_count,
                    "affectedIdCount": total,
                    "hint": "先解冻 blockers 中列出的全部音轨，或把其中的 placementId 移出选区后重试；整批原子校验，不会只删除其中几条",
                }),
            ),
        ));
    }
    Ok(removals)
}

/// 逐条定位并校验一个 placement 的 delta 移动；批量调用时失败会带 `batchIndex`/点名 id。
fn resolve_one_move(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    placement_id: EntityId,
    delta_tick: i64,
    target_track: Option<EntityId>,
    batch: Option<(usize, usize)>,
) -> Result<PlacementMove, Fault> {
    let batch_index = batch.map(|(index, _)| index);
    let affected_count = batch.map_or(1, |(_, total)| total);
    let Some((actual_track_id, found)) = find_placement_any_track(project, &placement_id)? else {
        return Err(fault_json!(entity_not_found, format!(
                "找不到摆放 {placement_id}（全工程未找到）；本次 move 全部未执行"
            ), "reason": "placementNotFound",
                "placementKind": PLACEMENT_KIND_MOVE,
                "placementId": placement_id.to_canonical_string(),
                "batchIndex": batch_index,
                "index": batch_index,
                "affectedIdCount": affected_count,
                "deltaTick": delta_tick,
                "movedCount": 0_usize,
                "movedPlacementCount": 0_usize,
                "stateChanged": false,
                "hint": "用 `yeban_query_project` 核对 tracks[].clips 的实际 placementId；整批原子校验，不会只移动其中几条"));
    };
    if !track_id.is_nil() && *track_id != actual_track_id {
        return Err(fault_json!(entity_not_found, format!(
                "音轨 {track_id} 上没有摆放 {placement_id}（实际位于音轨 {actual_track_id}）；本次 move 全部未执行"
            ), "reason": "placementNotFound",
                "placementKind": PLACEMENT_KIND_MOVE,
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "actualTrackId": actual_track_id.to_canonical_string(),
                "batchIndex": batch_index,
                "index": batch_index,
                "affectedIdCount": affected_count,
                "deltaTick": delta_tick,
                "movedCount": 0_usize,
                "movedPlacementCount": 0_usize,
                "stateChanged": false,
                "hint": format!("批量 move 按全工程唯一 placementId 定位，可省略顶层 `trackId`；或改为实际所在轨 `{actual_track_id}`")));
    }
    if !clip_id.is_nil() && found.clip_id != *clip_id {
        return Err(fault_json!(invalid_param, format!(
                "摆放 {placement_id} 引用的是片段 {}, 不是调用方给出的 `clipId` {clip_id}；本次 move 全部未执行",
                found.clip_id
            ), "reason": "placementClipMismatch",
                "placementKind": PLACEMENT_KIND_MOVE,
                "trackId": actual_track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "clipId": clip_id.to_canonical_string(),
                "placementClipId": found.clip_id.to_canonical_string(),
                "batchIndex": batch_index,
                "index": batch_index,
                "affectedIdCount": affected_count,
                "movedCount": 0_usize,
                "movedPlacementCount": 0_usize,
                "stateChanged": false,));
    }
    let new_start_tick = shifted_start_tick(found.start_tick, delta_tick);
    let end_tick = new_start_tick.and_then(|start| start.checked_add(found.duration_ticks));
    let Some(new_start_tick) = new_start_tick.filter(|start| {
        *start <= yeban_model::project::MAX_TIMELINE_TICK
            && end_tick.is_some_and(|end| end <= yeban_model::project::MAX_TIMELINE_TICK)
    }) else {
        return Err(fault_json!(out_of_range, format!(
                "摆放 {placement_id} 平移 {delta_tick} tick 后越界：startTick={} + delta → 超出 0..={}；本次 move 全部未执行",
                found.start_tick,
                yeban_model::project::MAX_TIMELINE_TICK
            ), "reason": "placementMoveOutOfRange",
                "placementKind": PLACEMENT_KIND_MOVE,
                "trackId": actual_track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "batchIndex": batch_index,
                "index": batch_index,
                "affectedIdCount": affected_count,
                "oldStartTick": found.start_tick,
                "deltaTick": delta_tick,
                "durationTicks": found.duration_ticks,
                "max": yeban_model::project::MAX_TIMELINE_TICK,
                "movedCount": 0_usize,
                "movedPlacementCount": 0_usize,
                "stateChanged": false,
                "hint": "所有摆放必须同时满足 0 <= newStartTick 且 newStartTick + durationTicks <= MAX_TIMELINE_TICK"));
    };
    Ok(PlacementMove {
        track_id: actual_track_id,
        target_track_id: target_track.unwrap_or(actual_track_id),
        placement_id,
        previous_start_tick: found.start_tick,
        new_start_tick,
    })
}

/// `old + delta` 的带符号溢出安全计算（负数下溢返回 `None`）。
fn shifted_start_tick(old: u64, delta: i64) -> Option<u64> {
    if delta >= 0 {
        old.checked_add(delta.unsigned_abs())
    } else {
        old.checked_sub(delta.unsigned_abs())
    }
}

/// 读 `placement.add` 自带的 `trackId`（可选；给了就是**放置目标轨**）。
pub fn placement_target_track(
    envelope: Option<&EntityId>,
    arguments: &Map<String, Value>,
) -> Result<Option<EntityId>, Fault> {
    let raw = some_or_return!(arguments.get(PLACEMENT_FIELD), Ok(None));
    let object = some_or_return!(raw.as_object(), Ok(None));
    let kind = object
        .get(PLACEMENT_KIND_FIELD)
        .and_then(Value::as_str)
        .unwrap_or(PLACEMENT_KIND_ADD);
    if kind != PLACEMENT_KIND_ADD {
        return Ok(None);
    }
    let value = some_or_return!(object.get(PLACEMENT_TARGET_TRACK_FIELD), Ok(None));
    let text = value.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!(
                "`{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}` 必须是字符串, 实际收到 {value}"
            ), "reason": "invalidPlacementTrackId",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}"),)
    })?;
    let target = text.parse::<EntityId>().map_err(|error| {
        fault_json!(invalid_param, format!("`{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}` 不是合法 ULID: {error}"), "reason": "invalidPlacementTrackId",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}"),
                "value": text,)
    })?;
    if let Some(envelope) = envelope
        && *envelope != target
    {
        return Err(fault_json!(invalid_param, format!(
                "`{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}` ({target}) 与顶层 `trackId` \
                 ({envelope}) 不一致: 两处身份必须指向同一条音轨, ⛔ 不静默取一"
            ), "reason": "placementTrackIdMismatch",
                "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_TARGET_TRACK_FIELD}"),
                "placementTrackId": target.to_canonical_string(),
                "envelopeTrackId": envelope.to_canonical_string(),
                "hint": "两处 trackId 指向不同音轨: 只写一处, 或让两处一致",));
    }
    Ok(Some(target))
}

/// 解析 `placement` 的 **`add` 形态**（缺省 = 对象不在场 ⇒ `None` ⇒ 不摆放 =
pub fn parse_placement(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    arguments: &Map<String, Value>,
    entity_ids: Option<&std::collections::HashSet<EntityId>>,
) -> Result<Option<ClipPlacement>, Fault> {
    let raw = some_or_return!(arguments.get(PLACEMENT_FIELD), Ok(None));
    let object = raw.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{PLACEMENT_FIELD}` 必须是对象, 实际收到 {raw}"))
    })?;
    reject_placement_fields(object, PLACEMENT_ADD_FIELDS, PLACEMENT_KIND_ADD)?;
    let resolved_track = placement_target_track(Some(track_id), arguments)?.unwrap_or(*track_id);
    let track_id = &resolved_track;
    let track = project
        .track(track_id)
        .map_err(|error| from_model("摆放的目标音轨", &error))?;
    reject_non_content_placement_target(project, *track_id, track)?;
    let entry = project
        .clip_pool
        .get(clip_id)
        .ok_or_else(|| Fault::clip_not_found_msg(format!("片段不存在: {clip_id}")))?;

    let content_extent = entry.content.notes().and_then(|notes| {
        notes
            .values()
            .map(|note| note.start_tick.saturating_add(note.duration_ticks))
            .max()
    });
    let placement = build_placement(
        project,
        object,
        track_id,
        clip_id,
        PlacementClipInfo {
            content_extent,
            is_midi: entry.content.notes().is_some(),
            is_audio: matches!(entry.content, ClipContent::Audio { .. }),
        },
        entity_ids,
    )?;
    if !track.clips.contains_key(&placement.id) {
        reject_cross_namespace_collision_with_index(
            project,
            placement.id,
            "placement.placementId",
            "clipPlacement",
            entity_ids,
        )?;
    }
    Ok(Some(placement))
}

/// 解析 `create: true` 与 `placement` **同给**时的摆放（`ADR-0018` D1）。
pub fn parse_placement_for_create(
    project: &YebanProjectV1,
    track_id: &EntityId,
    clip_id: &EntityId,
    ops: &[NoteOp],
    arguments: &Map<String, Value>,
) -> Result<ClipPlacement, Fault> {
    let raw = arguments
        .get(PLACEMENT_FIELD)
        .ok_or_else(|| Fault::invalid_param_msg(format!("`{PLACEMENT_FIELD}` 不在场")))?;
    let object = raw.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{PLACEMENT_FIELD}` 必须是对象, 实际收到 {raw}"))
    })?;
    reject_placement_fields(object, PLACEMENT_ADD_FIELDS, PLACEMENT_KIND_ADD)?;
    let resolved_track = placement_target_track(Some(track_id), arguments)?.unwrap_or(*track_id);
    let track_id = &resolved_track;
    if let Some(value) = object.get(PLACEMENT_KIND_FIELD) {
        let kind = value.as_str().ok_or_else(|| {
            fault_json!(invalid_param, format!(
                    "`{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}` 必须是字符串, 实际收到 {value}"
                ), "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}"),
                    "supportedPlacementKinds": [PLACEMENT_KIND_ADD],)
        })?;
        if kind != PLACEMENT_KIND_ADD {
            return Err(fault_json!(invalid_param, format!(
                    "`create: true` 时 `{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}` 只能是 \
                     `{PLACEMENT_KIND_ADD}`: 新片段还没有可平移 / 取走的摆放"
                ), "reason": "createPlacementKindMustBeAdd",
                    "field": format!("{PLACEMENT_FIELD}.{PLACEMENT_KIND_FIELD}"),
                    "placementKind": kind,
                    "supportedPlacementKinds": [PLACEMENT_KIND_ADD],
                    "hint": "去掉 `kind` (缺省即 `add`), 或改成 `add`; `move`/`remove` 要等片段已摆放",));
        }
    }
    let track = project
        .track(track_id)
        .map_err(|error| from_model("摆放的目标音轨", &error))?;
    reject_non_content_placement_target(project, *track_id, track)?;
    let content_extent = ops
        .iter()
        .filter_map(|op| match op {
            NoteOp::Add { note } => Some(note.start_tick.saturating_add(note.duration_ticks)),
            _ => None,
        })
        .max();
    let placement = build_placement(
        project,
        object,
        track_id,
        clip_id,
        PlacementClipInfo {
            content_extent,
            is_midi: true,
            is_audio: false,
        },
        None,
    )?;
    if placement.id == *clip_id {
        return Err(fault_json!(
            conflict,
            format!("新摆放身份 {} 不能与新片段身份相同（全工程实体身份必须唯一）", placement.id),
            "reason": "entityIdCollision",
            "field": "placement.placementId",
            "entityKind": "clipPlacement",
            "entityId": placement.id.to_canonical_string(),
            "hint": "省略 placement.placementId 让服务端派生，或换一个未占用的 ULID",
        ));
    }
    reject_cross_namespace_collision(
        project,
        None,
        placement.id,
        "placement.placementId",
        "clipPlacement",
        None,
    )?;
    Ok(placement)
}

/// 片段侧只读形状：`build_placement` 推导时长与校验字段适用性所需。
struct PlacementClipInfo {
    content_extent: Option<u64>,
    is_midi: bool,
    is_audio: bool,
}

/// `add` 形态的**共同构造器**：`parse_placement`（材料已在池里）与
fn build_placement(
    project: &YebanProjectV1,
    object: &Map<String, Value>,
    track_id: &EntityId,
    clip_id: &EntityId,
    clip_info: PlacementClipInfo,
    entity_ids: Option<&std::collections::HashSet<EntityId>>,
) -> Result<ClipPlacement, Fault> {
    reject_fade_on_non_audio_clip(object, clip_id, clip_info.is_audio)?;
    let start_tick = read_optional_u64(object, "startTick")?.unwrap_or(0);
    let duration_ticks = match read_optional_u64(object, "durationTicks")? {
        Some(0) => {
            return Err(
                fault_json!(invalid_param, "`placement.durationTicks` 必须 >= 1 (模型层拒绝零时值的摆放)", "field": format!("{PLACEMENT_FIELD}.durationTicks"),
                    "value": 0,),
            );
        }
        Some(value) => value,
        None => match clip_info.content_extent {
            Some(extent) if extent > 0 => extent,
            _ => {
                return Err(
                    fault_json!(invalid_param, "这个片段推不出长度 (非 MIDI 片段或空 MIDI 片段) ⇒ 必须显式给出 \
                     `placement.durationTicks`", "reason": "durationNotDerivable",
                        "field": format!("{PLACEMENT_FIELD}.durationTicks"),
                        "clipId": clip_id.to_canonical_string(),
                        "isMidi": clip_info.is_midi,),
                );
            }
        },
    };
    let loop_enabled = read_optional_bool(object, LOOP_ENABLED_FIELD)?.unwrap_or(false);
    let loop_start_tick = read_optional_u64(object, LOOP_START_TICK_FIELD)?.unwrap_or(0);
    let loop_end_tick = read_optional_u64(object, LOOP_END_TICK_FIELD)?;
    if !loop_enabled
        && (object.contains_key(LOOP_START_TICK_FIELD) || object.contains_key(LOOP_END_TICK_FIELD))
    {
        let reason = "placementFieldNotApplicable";
        return Err(fault_json!(invalid_param, format!(
                "`{PLACEMENT_FIELD}.{LOOP_START_TICK_FIELD}` / `{LOOP_END_TICK_FIELD}` 只在 \
                 `{LOOP_ENABLED_FIELD}: true` 时有意义"
            ), "reason": reason,
                "field": format!("{PLACEMENT_FIELD}.{LOOP_START_TICK_FIELD}"),
                "placementKind": PLACEMENT_KIND_ADD,
                "supportedPlacementFields": [
                    "startTick",
                    "durationTicks",
                    "placementId",
                    "muted",
                ],
                "hint": "给 `loopEnabled: true` 与循环区间; 关闭循环就别给区间（不静默丢弃）",));
    }
    let loop_end_tick = match loop_end_tick {
        Some(value) => value,
        None if loop_enabled => clip_info.content_extent.unwrap_or(duration_ticks),
        None => 0,
    };
    if loop_enabled && duration_ticks > 0 && loop_end_tick > duration_ticks {
        return Err(fault_json!(
            invalid_param,
            format!(
                "loopEndTick {} 超过摆放时长 {}（循环区间必须落在摆放范围内，否则超出的循环终点不会生效）",
                loop_end_tick, duration_ticks
            ),
            "field": format!("{PLACEMENT_FIELD}.{LOOP_END_TICK_FIELD}"),
            "reason": "loopEndBeyondPlacement",
            "durationTicks": duration_ticks,
            "received": loop_end_tick,
            "max": duration_ticks
        ));
    }
    let explicit_placement_id = object.contains_key("placementId");
    let placement_id = match object.get("placementId") {
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                Fault::invalid_param_msg("`placement.placementId` 必须是 26 字符 ULID 字符串")
            })?;
            EntityId::from_str(text).map_err(|error| {
                Fault::invalid_param_msg(format!("`placement.placementId` 不是合法 ULID: {error}"))
            })?
        }
        None => deterministic_id(&placement_label(
            &clip_id.to_canonical_string(),
            &track_id.to_canonical_string(),
            start_tick,
        )),
    };
    let mut placement = ClipPlacement {
        id: placement_id,
        clip_id: *clip_id,
        start_tick,
        duration_ticks,
        loop_config: LoopConfig {
            enabled: loop_enabled,
            start_tick: loop_start_tick,
            end_tick: loop_end_tick,
        },
        muted: read_optional_bool(object, "muted")?.unwrap_or(false),
        solo: false,
        offset_samples: None,
        fade_in_ticks: read_optional_u64(object, FADE_IN_TICKS_FIELD)?,
        fade_out_ticks: read_optional_u64(object, FADE_OUT_TICKS_FIELD)?,
        source_start_samples: match read_optional_u64(object, SOURCE_START_SAMPLES_FIELD)? {
            Some(value) => {
                if !clip_info.is_audio {
                    return Err(fault_json!(invalid_param, format!(
                            "`{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}` 只对音频片段有意义; 片段 {clip_id} 不是音频"
                        ), "reason": "sourceStartNotAudio",
                            "field": format!("{PLACEMENT_FIELD}.{SOURCE_START_SAMPLES_FIELD}"),
                            "clipId": clip_id.to_canonical_string(),
                            "hint": "素材内起点只改音频片段的读取位置; MIDI 片段删掉这个键",));
                }
                Some(value)
            }
            None => None,
        },
    };
    placement
        .validate()
        .map_err(|error| from_model("摆放校验", &error))?;
    if !explicit_placement_id {
        ensure_default_placement_id_free(project, track_id, &mut placement, entity_ids);
    }
    let track = project
        .track(track_id)
        .map_err(|error| from_model("placement target track", &error))?;
    match track.clips.get(&placement.id) {
        None => {}
        Some(existing) if *existing == placement => {
            return Err(fault_json!(conflict, format!(
                    "音轨 {track_id} 上已经有这条摆放 {} (逐字段相同), 没有可提交的改动",
                    placement.id
                ), "reason": "placementAlreadyExists",
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement.id.to_canonical_string(),
                    "hint": "幂等重放请用 `idempotencyKey`; 要挪位置就换 `placement.startTick`",));
        }
        Some(existing) => {
            return Err(fault_json!(conflict, format!(
                    "音轨 {track_id} 上已有摆放身份 {}, 但内容不同",
                    placement.id
                ), "reason": "placementIdConflict",
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement.id.to_canonical_string(),
                    "existing": serde_json::to_value(existing).unwrap_or(Value::Null),
                    "requested": serde_json::to_value(placement).unwrap_or(Value::Null),
                    "hint": "换一个 `placement.placementId`/`startTick`, 或给出逐字段相同的载荷",));
        }
    }
    Ok(placement)
}

/// 收 `fadeInTicks` / `fadeOutTicks` 之前先问一句"这个片段真能被 fade 吗"。
fn reject_fade_on_non_audio_clip(
    object: &Map<String, Value>,
    clip_id: &EntityId,
    is_audio: bool,
) -> Result<(), Fault> {
    if is_audio {
        return Ok(());
    }
    let field = some_or_return!(
        [FADE_IN_TICKS_FIELD, FADE_OUT_TICKS_FIELD]
            .into_iter()
            .find(|field| object.contains_key(*field)),
        Ok(())
    );
    Err(fault_json!(invalid_param, format!(
            "`{PLACEMENT_FIELD}.{field}` 只适用于**音频**片段: 这个片段是 MIDI/乐器内容, \
             渲染路径根本不读 fade (放进来只会持久化一个永远不生效的旋钮)"
        ), "reason": "placementFieldNotApplicable",
            "field": format!("{PLACEMENT_FIELD}.{field}"),
            "placementKind": PLACEMENT_KIND_ADD,
            "clipId": clip_id.to_canonical_string(),
            "clipContent": "midi",
            "supportedPlacementFields": [
                "startTick",
                "durationTicks",
                "placementId",
                "muted",
                "loopEnabled",
                "loopStartTick",
                "loopEndTick",
            ],
            "hint": "去掉 fade 键（MIDI 片段没有可淡的音频包络）；要淡入淡出就把音频片段摆上来",))
}

/// 拒绝 `placement` 对象里 `allowed` 之外的键（与 [`reject_unknown_note_fields`]
fn reject_placement_fields(
    object: &Map<String, Value>,
    allowed: &[&str],
    kind: &str,
) -> Result<(), Fault> {
    let unknown = some_or_return!(
        object.keys().find(|key| !allowed.contains(&key.as_str())),
        Ok(())
    );
    let known_in_another_shape =
        !allowed.contains(&unknown.as_str()) && PLACEMENT_ADD_FIELDS.contains(&unknown.as_str());
    let reason = if known_in_another_shape {
        "placementFieldNotApplicable"
    } else {
        "unknownPlacementField"
    };
    Err(fault_json!(invalid_param, format!(
            "`{PLACEMENT_FIELD}` 的 `{kind}` 形态不接受字段 `{unknown}` \
             (不是可选项缺失, 而是拼写/不支持/本形态不适用)"
        ), "reason": reason,
            "field": unknown,
            "placementKind": kind,
            "supportedPlacementFields": allowed,
            "stateChanged": false,
            "hint": "未知键不静默忽略: 去掉它, 或改用 supportedPlacementFields 里的字段",
            "nextStep": { "action": "未知键不静默忽略: 去掉它, 或改用 supportedPlacementFields 里的字段" },))
}

/// 读 `placement.placementId`（**必填** ULID；缺失 / 非字符串 / 不是 ULID 都拒绝）。
fn require_placement_id(object: &Map<String, Value>, kind: &str) -> Result<EntityId, Fault> {
    let Some(value) = object.get("placementId") else {
        let reason = match kind {
            "move" => "moveRequiresPlacementId",
            "swap" => "swapRequiresPlacementId",
            _ => "removeRequiresPlacementId",
        };
        return Err(
            fault_json!(invalid_param, format!("`{PLACEMENT_FIELD}` 的 `{kind}` 形态必须给出 `placementId`"), "reason": reason,
            "field": format!("{PLACEMENT_FIELD}.placementId"),
            "placementKind": kind,
            "hint": "`placementId` 缺省派生只属于 `add` 形态; 其余形态必须指名已有摆放",),
        );
    };
    let text = value.as_str().ok_or_else(|| {
        Fault::invalid_param_msg("`placement.placementId` 必须是 26 字符 ULID 字符串")
    })?;
    EntityId::from_str(text).map_err(|error| {
        Fault::invalid_param_msg(format!("`placement.placementId` 不是合法 ULID: {error}"))
    })
}

/// 按全工程唯一的 `placementId` 定位已有摆放（共享 clip 的多轨摆放各有独立 id）。
/// 返回 `Ok(Some((trackId, placement)))`；全工程不存在返回 `Ok(None)`；跨轨重复则响亮拒绝。
pub fn find_placement_any_track(
    project: &YebanProjectV1,
    placement_id: &EntityId,
) -> Result<Option<(EntityId, ClipPlacement)>, Fault> {
    let mut hits: Vec<(EntityId, ClipPlacement)> = project
        .tracks
        .iter()
        .filter_map(|(track_id, track)| {
            track
                .clips
                .get(placement_id)
                .map(|placement| (*track_id, *placement))
        })
        .collect();
    if hits.is_empty() {
        return Ok(None);
    }
    if hits.len() > 1 {
        let track_ids: Vec<String> = hits
            .iter()
            .map(|(track_id, _)| track_id.to_canonical_string())
            .collect();
        return Err(fault_json!(conflict, format!(
                "placementId {placement_id} 在多条音轨重复出现: {}",
                track_ids.join("、")
            ), "reason": "placementIdAmbiguous",
                "placementId": placement_id.to_canonical_string(),
                "trackIds": track_ids,
                "hint": "placementId 必须全工程唯一；请用 tracks[].clips 的实际 id 重试",));
    }
    Ok(hits.pop())
}

/// `placement` 为 move/remove/resize/sourceStart 且带可解析的 `placementId` 时，
/// 按全工程唯一定位返回摆放所在轨；`add`/缺 id/非法 ULID 返回 `None`，
/// 由 [`parse_placement_edit`] 给出精确的参数错误。
pub fn placement_edit_target_track(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
) -> Result<Option<EntityId>, Fault> {
    let Some(object) = arguments.get(PLACEMENT_FIELD).and_then(Value::as_object) else {
        return Ok(None);
    };
    let kind = object
        .get(PLACEMENT_KIND_FIELD)
        .and_then(Value::as_str)
        .unwrap_or(PLACEMENT_KIND_ADD);
    if kind == PLACEMENT_KIND_ADD {
        return Ok(None);
    }
    let Some(placement_id) = object
        .get("placementId")
        .and_then(Value::as_str)
        .and_then(|text| EntityId::from_str(text).ok())
    else {
        return Ok(None);
    };
    Ok(find_placement_any_track(project, &placement_id)?.map(|(track_id, _)| track_id))
}

/// 在目标音轨上找出 `placement_id` 这条**已经存在**的摆放，并核对调用方报的 `clip_id`。
fn existing_placement(
    project: &YebanProjectV1,
    track_id: &EntityId,
    placement_id: &EntityId,
    clip_id: &EntityId,
    kind: &str,
) -> Result<ClipPlacement, Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("摆放编辑的目标音轨", &error))?;
    let Some(found) = track.clips.get(placement_id) else {
        if let Some((actual_track_id, _)) = find_placement_any_track(project, placement_id)? {
            return Err(fault_json!(entity_not_found, format!(
                    "音轨 {track_id} 上没有摆放 {placement_id}（实际位于音轨 {actual_track_id}）"
                ), "reason": "placementNotFound",
                    "placementKind": kind,
                    "trackId": track_id.to_canonical_string(),
                    "placementId": placement_id.to_canonical_string(),
                    "placementCount": track.clips.len(),
                    "actualTrackId": actual_track_id.to_canonical_string(),
                    "stateChanged": false,
                    "hint": format!("摆放按 `placementId` 全工程唯一定位：省略顶层 `trackId` 可自动定位；或把顶层 `trackId` 改为实际所在轨 `{actual_track_id}`；`add` 形态才是新建"),));
        }
        return Err(
            fault_json!(entity_not_found, format!("音轨 {track_id} 上没有摆放 {placement_id}"), "reason": "placementNotFound",
                "placementKind": kind,
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "placementCount": track.clips.len(),
                "stateChanged": false,
                "hint": "全工程未找到该 placementId；`add` 形态才是新建，`move`/`remove` 只能作用在**已有**摆放上；请用 `yeban_query_project` 核对 tracks[].clips 的实际 id",),
        );
    };
    if !clip_id.is_nil() && found.clip_id != *clip_id {
        return Err(fault_json!(invalid_param, format!(
                "摆放 {placement_id} 引用的是片段 {}, 不是调用方给出的 `clipId` {clip_id}",
                found.clip_id
            ), "reason": "placementClipMismatch",
                "placementKind": kind,
                "trackId": track_id.to_canonical_string(),
                "placementId": placement_id.to_canonical_string(),
                "clipId": clip_id.to_canonical_string(),
                "placementClipId": found.clip_id.to_canonical_string(),
                "stateChanged": false,
                "hint": "顶层 `clipId` 须等于该摆放引用的片段，或省略顶层 `clipId` 按 placementId 定位",));
    }
    Ok(*found)
}

/// 读一个**可选**的非负整数键（缺省 = `None`；负数、非整数、溢出都拒绝）。
/// Placement call sites keep their `placement.*` path; clip-op callers use
/// [`read_optional_u64_in`] so the error names the op they actually submitted.
fn read_optional_u64(object: &Map<String, Value>, field: &str) -> Result<Option<u64>, Fault> {
    read_optional_u64_in(object, PLACEMENT_FIELD, field)
}

/// [`read_optional_u64`] with an explicit enclosing owner path prefix.
fn read_optional_u64_in(
    object: &Map<String, Value>,
    owner: &str,
    field: &str,
) -> Result<Option<u64>, Fault> {
    let value = some_or_return!(object.get(field), Ok(None));
    value.as_u64().map(Some).ok_or_else(|| {
        let path = format!("{owner}.{field}");
        fault_json!(
            invalid_param,
            format!("`{path}` 必须是非负整数, 实际收到 {}", bounded_value_echo(value)),
            "reason": "expectedNonNegativeInteger",
            "field": path.clone(),
            "path": path,
            "value": bounded_echo_value(value),
            "stateChanged": false,
        )
    })
}

/// 读一个**可选**的千分比键（缺省 = `None`；非整数拒绝；越界用 `OutOfRange` +
fn read_optional_u16_bounded(
    object: &Map<String, Value>,
    owner: &str,
    field: &str,
    min: u16,
    max: u16,
) -> Result<Option<u16>, Fault> {
    let value = some_or_return!(read_optional_u64_in(object, owner, field)?, Ok(None));
    if value < u64::from(min) || value > u64::from(max) {
        let path = format!("{owner}.{field}");
        return Err(
            fault_json!(out_of_range, format!("`{path}` 越界: {value} 不在 {min}..={max}"), "field": path.clone(),
                "path": path,
                "value": value,
                "min": min,
                "max": max,
                "stateChanged": false,),
        );
    }
    Ok(Some(u16::try_from(value).unwrap_or(max)))
}

/// 读一个**可选**的布尔键（缺省 = `None`；非布尔拒绝）。
fn read_optional_bool(object: &Map<String, Value>, field: &str) -> Result<Option<bool>, Fault> {
    let value = some_or_return!(object.get(field), Ok(None));
    value.as_bool().map(Some).ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{PLACEMENT_FIELD}.{field}` 必须是布尔值, 实际收到 {value}"
        ))
    })
}

/// 读一个**可选**的字符串键（缺省 = `None`；非字符串拒绝）。
fn read_optional_string(object: &Map<String, Value>, field: &str) -> Result<Option<String>, Fault> {
    let value = some_or_return!(object.get(field), Ok(None));
    value.as_str().map(str::to_owned).map(Some).ok_or_else(|| {
        Fault::invalid_param_msg(format!("`{field}` 必须是字符串, 实际收到 {value}"))
    })
}

/// 峰值同时发声数（在 `[start, start + duration)` 上的最大重叠）。
#[must_use]
pub fn peak_polyphony(notes: impl IntoIterator<Item = (u64, u64)>) -> usize {
    let mut events: Vec<(u64, i64)> = Vec::new();
    for (start, duration) in notes {
        events.push((start, 1));
        events.push((start.saturating_add(duration), -1));
    }
    events.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
    let mut current = 0_i64;
    let mut peak = 0_i64;
    for (_, delta) in events {
        current += delta;
        peak = peak.max(current);
    }
    usize::try_from(peak).unwrap_or(usize::MAX)
}

/// 检查已模拟完成的工程上某片段的发声数峰值（零深拷贝、零重复重放）。
pub(crate) fn check_polyphony_on_project(
    simulated: &YebanProjectV1,
    clip_id: &EntityId,
) -> Result<usize, Fault> {
    let notes = simulated
        .clip_pool
        .get(clip_id)
        .and_then(|entry| entry.content.notes())
        .map(|notes| {
            notes
                .values()
                .map(|note| (note.start_tick, note.duration_ticks))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let peak = peak_polyphony(notes);
    if peak > MAX_POLYPHONY {
        return Err(
            fault_json!(out_of_range, format!("片段 {clip_id} 的发声数峰值 {peak} 超过上限 {MAX_POLYPHONY}"), "clipId": clip_id.to_canonical_string(), "peak": peak, "limit": MAX_POLYPHONY),
        );
    }
    Ok(peak)
}

/// 检查某片段在施加 `ops` **之后**的发声数（在克隆体上模拟，不改原文档）。
pub fn check_polyphony(
    project: &YebanProjectV1,
    clip_id: &EntityId,
    ops: &[Op],
) -> Result<usize, Fault> {
    if !project.clip_pool.contains_key(clip_id) {
        return Ok(0);
    }
    let mut simulated = project.clone();
    for op in ops {
        op.apply(&mut simulated)
            .map_err(|error| from_model("音符操作模拟", &error))?;
    }
    check_polyphony_on_project(&simulated, clip_id)
}

/// 缺字段的统一错误。
fn missing(field: &str, expected: &str) -> Fault {
    fault_json!(invalid_param, format!("缺少 `{field}`（期望 {expected}）"), "reason": "missingField", "field": field, "stateChanged": false,)
}

/// 读 `0..=max` 的整数。
fn read_range(object: &Map<String, Value>, field: &str, min: u8, max: u8) -> Result<u8, Fault> {
    let value = object.get(field).ok_or_else(|| {
        fault_json!(invalid_param, format!("缺少 `{field}`（期望整数；合法值域 {min}..={max}）"), "field": field,
                "reason": "missingField",
                "min": min,
                "max": max,
                "expected": format!("integer in {min}..={max}"),
                "hint": format!("`{field}` 是必填整数，合法值域 {min}..={max}"),)
    })?;
    let number = value.as_i64().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{field}` 必须是整数, 实际收到 {}",
            bounded_value_echo(value)
        ))
    })?;
    if !(i64::from(min)..=i64::from(max)).contains(&number) {
        return Err(
            fault_json!(out_of_range, format!("`{field}` 越界: {number} 不在 {min}..={max}"), "field": field, "value": number, "min": min, "max": max),
        );
    }
    Ok(u8::try_from(number).unwrap_or(max))
}

/// 读非负整数。
fn read_u64(object: &Map<String, Value>, field: &str) -> Result<u64, Fault> {
    read_u64_path(object, field, field)
}

/// [`read_u64`] with an explicit enclosing owner path prefix.
fn read_u64_in(object: &Map<String, Value>, owner: &str, field: &str) -> Result<u64, Fault> {
    let path = format!("{owner}.{field}");
    read_u64_path(object, field, &path)
}

fn read_u64_path(object: &Map<String, Value>, field: &str, path: &str) -> Result<u64, Fault> {
    let value = object.get(field).ok_or_else(|| {
        fault_json!(invalid_param, format!("缺少 `{path}`（期望 非负整数）"), "reason": "missingField",
            "field": path, "path": path, "stateChanged": false,)
    })?;
    value.as_u64().ok_or_else(|| {
        fault_json!(invalid_param,
            format!("`{path}` 必须是非负整数, 实际收到 {}", bounded_value_echo(value)),
            "reason": "expectedNonNegativeInteger",
            "field": path, "path": path,
            "value": bounded_echo_value(value),
            "stateChanged": false,)
    })
}

/// 读一个非负整数并收窄到 `usize`（下标类字段专用）。
fn read_usize(object: &Map<String, Value>, field: &str) -> Result<usize, Fault> {
    let value = read_u64(object, field)?;
    usize::try_from(value).map_err(|_| {
        fault_json!(invalid_param, format!("`{field}` 超出本机 usize 表示范围: {value}"), "field": field,
                "reason": "indexTooLarge",
                "value": value,)
    })
}

/// 读 `i64`。
fn read_i64(object: &Map<String, Value>, field: &str) -> Result<i64, Fault> {
    let value = object.get(field).ok_or_else(|| missing(field, "整数"))?;
    value
        .as_i64()
        .ok_or_else(|| Fault::invalid_param_msg(format!("`{field}` 必须是整数, 实际收到 {value}")))
}

/// 读 `i8`。
fn read_i8(object: &Map<String, Value>, field: &str) -> Result<i8, Fault> {
    let number = read_i64(object, field)?;
    i8::try_from(number).map_err(|_| {
        fault_json!(out_of_range, format!("`{field}` 越界: {number} 不在 -128..=127"), "field": field, "value": number)
    })
}

/// 读相位对齐采样字段（`offsetSamples`/`delaySamples`）：模型合法区间是
/// ±[`yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES`] 采样，不是 i32
/// 全域。越界错误必须报模型区间并带 `min`/`max`，否则 recovery 的
/// nextStep 只会钳到 i32 极值、照抄重试仍越界（ISS-MYA30K9F-DC17FA）。
fn read_phase_align_samples(object: &Map<String, Value>, field: &str) -> Result<i32, Fault> {
    let number = read_i64(object, field)?;
    let max = i64::from(yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES);
    if !(-max..=max).contains(&number) {
        return Err(fault_json!(
            out_of_range,
            format!("`{field}` 越界: {number} 不在 -{max}..={max}"),
            "field": field,
            "value": number,
            "min": -max,
            "max": max
        ));
    }
    i32::try_from(number).map_err(|_| {
        fault_json!(out_of_range, format!("`{field}` 越界: {number} 不在 -{max}..={max}"), "field": field, "value": number, "min": -max, "max": max)
    })
}

/// 读一个**可选**的有限 `f64` 字段：整键缺省 = `None`；给了则按
fn read_optional_finite_f64(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<f64>, Fault> {
    if !object.contains_key(field) {
        return Ok(None);
    }
    read_required_finite_f64(object, field).map(Some)
}

/// 读一个**可选**的 `EntityId` 字段：整键缺省 = `None`（回退语义）；
fn read_optional_id(object: &Map<String, Value>, field: &str) -> Result<Option<EntityId>, Fault> {
    if object.contains_key(field) {
        Ok(Some(read_id(object, field)?))
    } else {
        Ok(None)
    }
}

/// 读 `EntityId`。
fn read_id(object: &Map<String, Value>, field: &str) -> Result<EntityId, Fault> {
    let value = object
        .get(field)
        .ok_or_else(|| missing(field, "26 字符 ULID 字符串"))?;
    let text = value.as_str().ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是字符串, 实际收到 {value}"), "field": field,
                "reason": format!("{field}MustBeString"),
                "received": value,)
    })?;
    EntityId::from_str(text).map_err(|error| {
        fault_json!(invalid_param, format!("`{field}` 不是合法 ULID: {error}"), "field": field,
                "reason": "invalidUlid",
                "expected": "26 字符 ULID 字符串",)
    })
}

#[cfg(test)]
mod transport_config_tests {
    //! `setTransportConfig` 的载荷判据（T-FIX-2016956）：预备小节数越界响亮拒绝，
    //! 节拍器音量不在载荷内 ⇒ 编译期从当前文档继承，不静默打回缺省。
    use super::{SET_TRANSPORT_CONFIG_KIND, compile, parse_ops, read_range};
    use crate::domain::error::Fault;
    use serde_json::{Value, json};
    use yeban_model::EntityId;
    use yeban_model::ops::Op;
    use yeban_model::project::MAX_COUNT_IN_BARS;

    fn payload(count_in_bars: u64) -> Value {
        json!([{
            "kind": SET_TRANSPORT_CONFIG_KIND,
            "metronomeEnabled": true,
            "countInBars": count_in_bars,
            "launchQuantization": "Bar",
        }])
    }

    fn domain_fault(fault: &Fault) -> (&str, &Value) {
        match fault {
            Fault::Domain {
                message,
                data: Some(data),
                ..
            } => (message.as_str(), data),
            other => panic!("期望领域失败, 实际 {other:?}"),
        }
    }

    #[test]
    fn accepts_the_whole_documented_domain() {
        for count_in_bars in 0..=MAX_COUNT_IN_BARS {
            let ops = parse_ops(&payload(u64::from(count_in_bars))).expect("域内必须通过");
            assert_eq!(ops.len(), 1);
        }
    }

    #[test]
    fn rejects_count_in_bars_above_max_loudly() {
        let fault = parse_ops(&payload(3)).expect_err("3 必须被拒");
        let (message, data) = domain_fault(&fault);
        assert_eq!(data["reason"], json!("valueOutOfRange"));
        assert_eq!(data["max"], json!(MAX_COUNT_IN_BARS));
        assert_eq!(data["received"], json!(3));
        assert!(
            message.contains("0..=2"),
            "错误信息必须报出允许范围, 实际: {message}"
        );
    }

    #[test]
    fn metronome_volume_is_optional_and_bounded() {
        let mut project = yeban_model::samples::default_project();
        project.transport.metronome_volume = 60;
        let track_id = project.master_bus_track_id;
        let with_volume = json!([{
            "kind": SET_TRANSPORT_CONFIG_KIND,
            "metronomeEnabled": true,
            "countInBars": 1,
            "launchQuantization": "Bar",
            "metronomeVolume": 35
        }]);
        let ops = parse_ops(&with_volume).expect("metronomeVolume 35 合法");
        let compiled = compile(&project, &track_id, &EntityId::default(), &ops).expect("编译成功");
        let Op::SetTransportConfig { new_config, .. } = compiled[0] else {
            panic!("必须是走带配置 op");
        };
        assert_eq!(new_config.metronome_volume, 35);
        let out_of_range = json!([{
            "kind": SET_TRANSPORT_CONFIG_KIND,
            "metronomeEnabled": true,
            "countInBars": 1,
            "launchQuantization": "Bar",
            "metronomeVolume": 101
        }]);
        let fault = parse_ops(&out_of_range).expect_err("101 必须被拒");
        let (_, data) = domain_fault(&fault);
        assert_eq!(data["reason"], json!("metronomeVolumeOutOfRange"));
    }

    #[test]
    fn malformed_string_detail_echo_is_bounded() {
        // T-FIX-2021095: 100k 字符畸形字符串的 detail 不得全量回显
        // （received 已由 recovery 归一化截断，detail 须在源头有界）。
        let long = |ch: &str| ch.repeat(100_000);
        let cases: Vec<(Value, &str)> = vec![
            (
                json!([{
                    "kind": SET_TRANSPORT_CONFIG_KIND,
                    "metronomeEnabled": true,
                    "countInBars": 1,
                    "launchQuantization": "Bar",
                    "metronomeVolume": long("9"),
                }]),
                "metronomeVolumeOutOfRange",
            ),
            (
                json!([{
                    "kind": SET_TRANSPORT_CONFIG_KIND,
                    "metronomeEnabled": long("t"),
                    "countInBars": 1,
                    "launchQuantization": "Bar",
                }]),
                "valueMustBeBoolean",
            ),
            (
                json!([{
                    "kind": SET_TRANSPORT_CONFIG_KIND,
                    "metronomeEnabled": true,
                    "countInBars": 1,
                    "launchQuantization": long("x"),
                }]),
                "unknownLaunchQuantization",
            ),
            (
                json!([{
                    "kind": SET_TRANSPORT_CONFIG_KIND,
                    "metronomeEnabled": true,
                    "countInBars": long("7"),
                    "launchQuantization": "Bar",
                }]),
                "valueMustBeUnsignedInteger",
            ),
        ];
        for (payload, reason) in cases {
            let fault = parse_ops(&payload).expect_err("畸形字符串必须被拒");
            let (message, data) = domain_fault(&fault);
            assert_eq!(data["reason"], json!(reason));
            assert!(
                message.chars().count() < 400,
                "{reason} detail 必须有界, 实际 {} 字符",
                message.chars().count()
            );
            assert!(
                message.contains("100000 chars total"),
                "{reason} detail 必须披露总长度, 实际: {message}"
            );
        }
        // 未知键名本身超长时 detail 与 unsupportedFields 同样有界。
        let mut op = serde_json::Map::new();
        op.insert("kind".to_owned(), json!(SET_TRANSPORT_CONFIG_KIND));
        op.insert("metronomeEnabled".to_owned(), json!(true));
        op.insert("countInBars".to_owned(), json!(1));
        op.insert("launchQuantization".to_owned(), json!("Bar"));
        op.insert(long("k"), json!(1));
        let fault = parse_ops(&json!([Value::Object(op)])).expect_err("未知键必须被拒");
        let (message, data) = domain_fault(&fault);
        assert_eq!(data["reason"], json!("unknownTransportConfigField"));
        assert!(
            message.chars().count() < 400,
            "未知键 detail 必须有界, 实际 {} 字符",
            message.chars().count()
        );
        let unsupported = data["unsupportedFields"][0]
            .as_str()
            .expect("unsupportedFields 首项是字符串");
        assert!(
            unsupported.chars().count() < 100,
            "unsupportedFields 必须有界, 实际 {} 字符",
            unsupported.chars().count()
        );
        // 同族 velocity detail（read_range）一并有界。
        let mut object = serde_json::Map::new();
        object.insert("velocity".to_owned(), json!(long("5")));
        let fault = read_range(&object, "velocity", 0, 127).expect_err("字符串 velocity 必须被拒");
        let Fault::Domain { message, .. } = &fault else {
            panic!("期望领域失败, 实际 {fault:?}");
        };
        assert!(
            message.chars().count() < 400,
            "velocity detail 必须有界, 实际 {} 字符",
            message.chars().count()
        );
        assert!(message.contains("100000 chars total"), "实际: {message}");
    }

    #[test]
    fn compile_keeps_unmentioned_transport_fields_of_the_document() {
        let mut project = yeban_model::samples::default_project();
        project.transport.metronome_volume = 60;
        project.transport.punch_in_tick = Some(960);
        project.transport.punch_out_tick = Some(3840);
        project.transport.cycle_start_tick = Some(1920);
        project.transport.cycle_end_tick = Some(7680);
        project.transport.playhead_ticks = Some(240);
        let track_id = project.master_bus_track_id;
        let ops = parse_ops(&payload(1)).expect("合法载荷");
        let compiled =
            compile(&project, &track_id, &EntityId::default(), &ops).expect("编译必须成功");
        let Op::SetTransportConfig { new_config, .. } = compiled[0] else {
            panic!("必须是走带配置 op");
        };
        assert_eq!(
            new_config.metronome_volume, 60,
            "改预备拍不得把用户调好的音量打回缺省"
        );
        assert_eq!(new_config.count_in_bars, 1);
        assert_eq!(
            new_config.punch_in_tick,
            Some(960),
            "改预备拍不得清掉 punch-in"
        );
        assert_eq!(
            new_config.punch_out_tick,
            Some(3840),
            "改预备拍不得清掉 punch-out"
        );
        assert_eq!(
            new_config.cycle_start_tick,
            Some(1920),
            "改预备拍不得清掉 cycle 起点"
        );
        assert_eq!(
            new_config.cycle_end_tick,
            Some(7680),
            "改预备拍不得清掉 cycle 终点"
        );
        assert_eq!(
            new_config.playhead_ticks,
            Some(240),
            "改预备拍不得清掉保存的播放头"
        );
    }
}

#[cfg(test)]
mod track_flag_bool_echo_tests {
    //! T-FIX-2021376: 布尔错类型 detail 不得全量回显畸形大字符串
    //! （`value`/`mute`/`solo` 三分支 + 同族 scene/lane 布尔读法）。
    use super::{parse_ops, read_optional_lane_bool, read_optional_scene_bool};
    use crate::domain::error::Fault;
    use serde_json::{Map, Value, json};

    fn assert_bounded(fault: &Fault) {
        let Fault::Domain {
            message,
            data: Some(data),
            ..
        } = fault
        else {
            panic!("期望领域失败, 实际 {fault:?}");
        };
        assert_eq!(data["reason"], json!("valueMustBeBoolean"));
        assert!(
            message.chars().count() < 400,
            "detail 必须有界, 实际 {} 字符",
            message.chars().count()
        );
        assert!(
            message.contains("100000 chars total"),
            "detail 必须披露总长度, 实际: {message}"
        );
    }

    #[test]
    fn malformed_bool_detail_echo_is_bounded() {
        let long = "x".repeat(100_000);
        for payload in [
            json!([{ "kind": "setTrackMute", "value": long }]),
            json!([{ "kind": "setTrackMute", "mute": long }]),
            json!([{ "kind": "setTrackSolo", "value": long }]),
            json!([{ "kind": "setTrackSolo", "solo": long }]),
            json!([{ "kind": "setTrackPolarity", "value": long }]),
            json!([{ "kind": "setTrackPolarity", "invert_polarity": long }]),
        ] {
            let fault = parse_ops(&payload).expect_err("字符串开关必须被拒");
            assert_bounded(&fault);
        }
        let mut object = Map::new();
        object.insert("create".to_owned(), Value::String(long.clone()));
        assert_bounded(
            &read_optional_scene_bool(&object, "create").expect_err("字符串布尔必须被拒"),
        );
        assert_bounded(
            &read_optional_lane_bool(&object, "create").expect_err("字符串布尔必须被拒"),
        );
        // 短输入保持原样回显，既有文案不变。
        let fault = parse_ops(&json!([{ "kind": "setTrackMute", "mute": "yes" }]))
            .expect_err("字符串开关必须被拒");
        let Fault::Domain { message, .. } = &fault else {
            panic!("期望领域失败, 实际 {fault:?}");
        };
        assert!(message.contains("实际收到 \"yes\""), "实际: {message}");
    }
}

#[cfg(test)]
mod hex_color_write_tests {
    use super::*;

    fn fault_text(fault: &Fault) -> String {
        format!("{fault:?}")
    }

    #[test]
    fn section_color_rejects_invalid_hex_loudly() {
        for bad in ["red", "#12", "#gggggg"] {
            let payload: Map<String, Value> =
                serde_json::from_value(serde_json::json!({ "color": bad })).unwrap();
            let fault = parse_section_patch(&payload).expect_err("非法段落色必须被拒");
            assert!(
                fault_text(&fault).contains("#RRGGBB"),
                "错误信息须含合法写法: {fault:?}"
            );
        }
    }

    #[test]
    fn scene_color_rejects_invalid_hex_loudly() {
        let payload: Map<String, Value> =
            serde_json::from_value(serde_json::json!({ "color": "red" })).unwrap();
        let fault = parse_scene_patch(&payload).expect_err("非法场景色必须被拒");
        assert!(fault_text(&fault).contains("#RRGGBB"), "{fault:?}");
    }

    #[test]
    fn section_and_scene_color_accept_legal_hex() {
        for (good, canonical) in [
            ("#abc", "#AABBCC"),
            ("abc", "#AABBCC"),
            ("#2C3A63", "#2C3A63"),
            ("2c3a63", "#2C3A63"),
        ] {
            let payload: Map<String, Value> =
                serde_json::from_value(serde_json::json!({ "color": good })).unwrap();
            assert_eq!(
                parse_section_patch(&payload).unwrap().color,
                Some(Some(canonical.to_owned()))
            );
            assert_eq!(
                parse_scene_patch(&payload).unwrap().color,
                Some(Some(canonical.to_owned()))
            );
        }
    }

    #[test]
    fn track_color_rejects_invalid_hex_loudly() {
        let ops = serde_json::json!([{
            "kind": "setTrackColor",
            "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "color": "red",
        }]);
        let fault = parse_ops(&ops).expect_err("非法轨道色必须被拒");
        assert!(fault_text(&fault).contains("#RRGGBB"), "{fault:?}");
        let ops = serde_json::json!([{
            "kind": "setTrackColor",
            "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "color": "#2C3A63",
        }]);
        assert!(parse_ops(&ops).is_ok());
        let ops = serde_json::json!([{
            "kind": "setTrackColor",
            "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "color": "abc",
        }]);
        let parsed = parse_ops(&ops).expect("合法短 hex");
        assert!(matches!(
            &parsed[0],
            NoteOp::SetTrackColor { new_color: Some(color), .. } if color == "#AABBCC"
        ));
    }
}

#[cfg(test)]
mod quantize_clip_swing_tests {
    use super::{NoteOp, parse_ops};
    use serde_json::json;

    fn swing_of(value: serde_json::Value) -> Result<u16, String> {
        let ops = parse_ops(&value).map_err(|fault| format!("{fault:?}"))?;
        match &ops[0] {
            NoteOp::QuantizeClip { swing_permille, .. } => Ok(*swing_permille),
            other => Err(format!("unexpected op: {other:?}")),
        }
    }

    #[test]
    fn swing_defaults_to_straight() {
        assert_eq!(
            swing_of(json!([{"kind": "quantizeClip", "gridTicks": 240}])),
            Ok(0)
        );
    }

    #[test]
    fn swing_explicit_value_parses() {
        assert_eq!(
            swing_of(json!([{"kind": "quantizeClip", "gridTicks": 240, "swingPermille": 1000}])),
            Ok(1000)
        );
    }

    /// T-FIX-2021066: `noteIds: null` (and any non-array) must be rejected
    /// loudly instead of silently selecting the whole clip; a valid array
    /// and an omitted field keep working.
    #[test]
    fn quantize_note_ids_non_array_rejected() {
        use super::super::error::Fault;
        use crate::tools::ErrorCode;
        for bad in [json!(null), json!("x"), json!(3), json!({})] {
            let fault = parse_ops(&json!([{
                "kind": "quantizeClip", "gridTicks": 480, "noteIds": bad
            }]))
            .expect_err("non-array noteIds must be rejected");
            match &fault {
                Fault::Domain { code, data, .. } => {
                    assert_eq!(*code, ErrorCode::InvalidParameterRange);
                    let data = data.as_ref().expect("structured data");
                    assert_eq!(data["field"], "noteIds");
                    assert_eq!(data["stateChanged"], false);
                }
                other => panic!("unexpected fault: {other:?}"),
            }
        }
        assert!(parse_ops(&json!([{"kind": "quantizeClip", "gridTicks": 480}])).is_ok());
        assert!(
            parse_ops(&json!([{
                "kind": "quantizeClip", "gridTicks": 480,
                "noteIds": ["01ARZ3NDEKTSV4RRFFQ69G5FAV"]
            }]))
            .is_ok()
        );
    }

    #[test]
    fn swing_out_of_range_rejected() {
        assert!(
            swing_of(json!([{"kind": "quantizeClip", "gridTicks": 240, "swingPermille": 1001}]))
                .is_err()
        );
    }
}

#[cfg(test)]
mod lane_write_mode_tests {
    use super::{
        AutomationWriteMode, LANE_WRITE_MODES, lane_write_mode_name, parse_lane_write_mode,
        write_mode_name,
    };

    #[test]
    fn canonical_names_parse_and_roundtrip() {
        let expected = [
            ("Off", AutomationWriteMode::Off),
            ("Write", AutomationWriteMode::Write),
            ("Touch", AutomationWriteMode::Touch),
            ("Latch", AutomationWriteMode::Latch),
        ];
        assert_eq!(LANE_WRITE_MODES.len(), expected.len());
        for (index, (name, mode)) in expected.iter().enumerate() {
            assert_eq!(LANE_WRITE_MODES[index], *name);
            assert_eq!(parse_lane_write_mode(name), Some(*mode));
            assert_eq!(lane_write_mode_name(*mode), *name);
            assert_eq!(write_mode_name(*mode), *name);
        }
    }

    #[test]
    fn unknown_or_alias_names_rejected() {
        for text in ["", "off", "OFF", "write", "Read", " Off", "Off "] {
            assert_eq!(parse_lane_write_mode(text), None, "{text:?}");
        }
    }
}

#[cfg(test)]
mod set_track_sampler_regression_tests {
    use super::*;
    use serde_json::json;
    use yeban_model::project::{TrackKind, TrackV3};

    fn project_with_track(kind: TrackKind) -> (YebanProjectV1, EntityId) {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "T".to_owned(),
                kind,
                ..TrackV3::default()
            },
        );
        (project, track_id)
    }

    #[test]
    fn sampler_binding_accepts_op_only_track_id_on_midi_track() {
        let (project, track_id) = project_with_track(TrackKind::Midi);
        let ops = parse_ops(&json!([{
            "kind": "setTrackSampler",
            "trackId": track_id.to_canonical_string(),
            "sampler": "instrument.sfz"
        }]))
        .expect("parse ops");
        let compiled = compile(&project, &EntityId::default(), &EntityId::default(), &ops)
            .expect("op-only trackId must compile");
        assert!(matches!(
            compiled.as_slice(),
            [Op::SetTrackSampler { track_id: id, .. }] if *id == track_id
        ));
    }

    #[test]
    fn sampler_binding_rejects_non_midi_track() {
        for kind in [TrackKind::Audio, TrackKind::AuxReturn, TrackKind::Master] {
            let (project, track_id) = project_with_track(kind);
            let ops = parse_ops(&json!([{
                "kind": "setTrackSampler",
                "trackId": track_id.to_canonical_string(),
                "sampler": "instrument.sfz"
            }]))
            .expect("parse ops");
            let error = compile(&project, &EntityId::default(), &EntityId::default(), &ops)
                .expect_err("non-MIDI track must be rejected");
            let rendered = format!("{error:?}");
            assert!(
                rendered.contains("samplerRequiresMidiTrack"),
                "kind={kind:?} error={rendered}"
            );
        }
    }
}

#[cfg(test)]
mod audio_extras_transform_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stretch_and_pitch_are_accepted_and_bounded() {
        let ops = json!([{
            "kind": "setClipAudioExtras",
            "clipId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "stretchRatio": 2.0,
            "pitchShiftCents": -300.0
        }]);
        let parsed = parse_ops(&ops).expect("valid stretch/pitch must parse");
        match &parsed[0] {
            NoteOp::SetClipAudioExtras {
                new_stretch_ratio,
                new_pitch_shift_cents,
                ..
            } => {
                assert_eq!(*new_stretch_ratio, Some(2.0));
                assert_eq!(*new_pitch_shift_cents, Some(-300.0));
            }
            other => panic!("unexpected op: {other:?}"),
        }
        let bad_stretch = json!([{
            "kind": "setClipAudioExtras",
            "clipId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "stretchRatio": 8.0
        }]);
        let fault = parse_ops(&bad_stretch).expect_err("stretch > 4.0 must be rejected");
        assert!(
            format!("{fault:?}").contains("stretchRatioOutOfRange"),
            "{fault:?}"
        );
        let bad_pitch = json!([{
            "kind": "setClipAudioExtras",
            "clipId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "pitchShiftCents": 1300.0
        }]);
        let fault = parse_ops(&bad_pitch).expect_err("pitch > 1200 must be rejected");
        assert!(
            format!("{fault:?}").contains("pitchShiftCentsOutOfRange"),
            "{fault:?}"
        );
    }
}

#[cfg(test)]
mod duplicate_clip_envelope_tests {
    use super::NoteOp;
    use yeban_model::EntityId;

    #[test]
    fn duplicate_clip_with_own_track_does_not_require_top_level_track() {
        let op = NoteOp::DuplicateClip {
            clip_id: None,
            new_clip_id: None,
            name: None,
            track_id: Some(EntityId::new()),
            start_tick: Some(0),
            duration_ticks: None,
        };
        assert!(
            !op.reads_envelope_track(),
            "自带 ops[].trackId 的 duplicateClip 不应再要求顶层 trackId"
        );
        let pool_only = NoteOp::DuplicateClip {
            clip_id: None,
            new_clip_id: None,
            name: None,
            track_id: None,
            start_tick: None,
            duration_ticks: None,
        };
        assert!(
            pool_only.reads_envelope_track(),
            "无 trackId 时仅池复制无需顶层轨也应不受轨门控；当前返回 true 以保持既有约束"
        );
    }
}

#[cfg(test)]
mod move_envelope_track_tests {
    use super::{NoteOp, parse_ops, reject_duplicate_placement_fades};
    use serde_json::json;
    use yeban_model::EntityId;

    #[test]
    fn move_accepts_single_delta_and_rejects_missing_both() {
        let parsed = parse_ops(&json!([{
            "kind": "move",
            "noteId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "deltaPitch": 12
        }]))
        .expect("只改音高不应强制 deltaTick");
        match &parsed[0] {
            NoteOp::Move {
                delta_tick,
                delta_pitch,
                ..
            } => {
                assert_eq!(*delta_tick, 0);
                assert_eq!(*delta_pitch, 12);
            }
            other => panic!("unexpected op: {other:?}"),
        }
        let fault = parse_ops(&json!([{
            "kind": "move",
            "noteId": "01ARZ3NDEKTSV4RRFFQ69G5FAV"
        }]))
        .expect_err("deltaTick 与 deltaPitch 都缺必须拒绝");
        assert!(
            format!("{fault:?}").contains("moveNeedsDelta"),
            "错误原因必须点名 moveNeedsDelta: {fault:?}"
        );
    }

    #[test]
    fn clip_level_ops_do_not_require_envelope_track() {
        assert!(
            !NoteOp::QuantizeClip {
                grid_ticks: 240,
                strength_permille: 1000,
                swing_permille: 0,
                selection: super::NoteSelectionFilter::default(),
            }
            .reads_envelope_track()
        );
        assert!(
            !NoteOp::TransposeClip {
                delta_pitch: 1,
                selection: super::NoteSelectionFilter::default(),
            }
            .reads_envelope_track()
        );
    }

    #[test]
    fn duplicate_placement_fades_in_one_batch_are_rejected() {
        let id = EntityId::default();
        let ops = vec![
            NoteOp::SetClipPlacementFade {
                track_id: id,
                placement_id: id,
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks: Some(Some(240)),
                new_fade_out_ticks: None,
            },
            NoteOp::SetClipPlacementFade {
                track_id: id,
                placement_id: id,
                old_fade_in_ticks: None,
                old_fade_out_ticks: None,
                new_fade_in_ticks: None,
                new_fade_out_ticks: Some(Some(240)),
            },
        ];
        let fault =
            reject_duplicate_placement_fades(&ops).expect_err("同批两条同摆放淡值设置必须拒绝");
        assert!(format!("{fault:?}").contains("duplicatePlacementFade"));
    }
}

#[cfg(test)]
mod clip_placement_fade_partial_tests {
    use super::{
        Fault, Locale, clip_placement_fade_clear_warnings, compile, compile_attributed, parse_ops,
        parse_ops_attributed_with_locale,
    };
    use serde_json::json;
    use yeban_model::{
        AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, Op, TrackV3, YebanProjectV1,
    };

    fn project_with_fades() -> (YebanProjectV1, EntityId, EntityId, EntityId) {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "audio".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::parse("a".repeat(64)).expect("asset hash"),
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
            ..TrackV3::default()
        };
        let mut placement_ids = Vec::new();
        for (fade_in, fade_out) in [(100, 200), (300, 400)] {
            let placement_id = EntityId::new();
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    duration_ticks: 3840,
                    fade_in_ticks: Some(fade_in),
                    fade_out_ticks: Some(fade_out),
                    ..ClipPlacement::default()
                },
            );
            placement_ids.push(placement_id);
        }
        project.tracks.insert(track_id, track);
        (project, track_id, placement_ids[0], placement_ids[1])
    }

    fn compiled_fades(
        project: &YebanProjectV1,
        track_id: EntityId,
        ops: &serde_json::Value,
    ) -> Vec<(Option<u64>, Option<u64>)> {
        let parsed = parse_ops(ops).expect("fade op 必须可解析");
        compile(project, &track_id, &EntityId::default(), &parsed)
            .expect("fade op 必须可编译")
            .iter()
            .map(|op| match op {
                Op::SetClipPlacementFade {
                    new_fade_in_ticks,
                    new_fade_out_ticks,
                    ..
                } => (*new_fade_in_ticks, *new_fade_out_ticks),
                other => panic!("unexpected op: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn batch_fade_in_only_keeps_each_placements_fade_out() {
        let (project, track_id, first, second) = project_with_fades();
        let fades = compiled_fades(
            &project,
            track_id,
            &json!([{
                "kind": "setClipPlacementFade",
                "trackId": track_id.to_canonical_string(),
                "placementIds": [first.to_canonical_string(), second.to_canonical_string()],
                "fadeInTicks": 120
            }]),
        );
        assert_eq!(fades, vec![(Some(120), Some(200)), (Some(120), Some(400))]);
    }

    #[test]
    fn explicit_null_clears_one_side_and_double_null_clears_both() {
        let (project, track_id, first, _) = project_with_fades();
        let one = compiled_fades(
            &project,
            track_id,
            &json!([{
                "kind": "setClipPlacementFade",
                "trackId": track_id.to_canonical_string(),
                "placementId": first.to_canonical_string(),
                "fadeOutTicks": null
            }]),
        );
        assert_eq!(one, vec![(Some(100), None)]);
        let both = compiled_fades(
            &project,
            track_id,
            &json!([{
                "kind": "setClipPlacementFade",
                "trackId": track_id.to_canonical_string(),
                "placementId": first.to_canonical_string(),
                "fadeInTicks": null,
                "fadeOutTicks": null
            }]),
        );
        assert_eq!(both, vec![(None, None)]);
        // null 清除必须披露：单侧与双侧计数、被清除侧分开报。
        let parsed = parse_ops(&json!([{
            "kind": "setClipPlacementFade",
            "trackId": track_id.to_canonical_string(),
            "placementId": first.to_canonical_string(),
            "fadeInTicks": null,
            "fadeOutTicks": null
        }]))
        .expect("双 null 可解析");
        let warnings = clip_placement_fade_clear_warnings(&project, &parsed);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["code"], json!("clipPlacementFadeCleared"));
        assert_eq!(warnings[0]["clearedCount"], json!(2));
        assert_eq!(warnings[0]["fadeInClearedCount"], json!(1));
        assert_eq!(warnings[0]["fadeOutClearedCount"], json!(1));
        assert_eq!(warnings[0]["placementCount"], json!(1));
        // 只设值/省略不报清除。
        let parsed = parse_ops(&json!([{
            "kind": "setClipPlacementFade",
            "trackId": track_id.to_canonical_string(),
            "placementId": first.to_canonical_string(),
            "fadeInTicks": 120
        }]))
        .expect("单侧设值可解析");
        assert!(clip_placement_fade_clear_warnings(&project, &parsed).is_empty());
    }

    #[test]
    fn omitting_both_fade_fields_is_rejected_loudly() {
        let (_, track_id, first, _) = project_with_fades();
        let fault = parse_ops(&json!([{
            "kind": "setClipPlacementFade",
            "trackId": track_id.to_canonical_string(),
            "placementId": first.to_canonical_string()
        }]))
        .expect_err("两侧都省略是空操作，必须拒绝");
        assert!(
            format!("{fault:?}").contains("clipPlacementFadeNoFields"),
            "错误原因必须点名 clipPlacementFadeNoFields: {fault:?}"
        );
    }

    fn fault_data(fault: Fault) -> serde_json::Value {
        match fault {
            Fault::Domain { data, .. } => data.expect("fade fault must carry data"),
            other => panic!("unexpected fault: {other:?}"),
        }
    }

    fn attributed_fault(
        project: &YebanProjectV1,
        track_id: EntityId,
        ops: &serde_json::Value,
    ) -> serde_json::Value {
        let parsed =
            parse_ops_attributed_with_locale(ops, Locale::default()).expect("fade op must parse");
        let (ops, origins): (Vec<_>, Vec<_>) = parsed.into_iter().unzip();
        fault_data(
            compile_attributed(project, &track_id, &EntityId::default(), &ops, &origins)
                .expect_err("out-of-range fade must be rejected"),
        )
    }

    #[test]
    fn single_out_of_range_fade_names_placement_and_received() {
        let (project, track_id, first, _) = project_with_fades();
        let data = attributed_fault(
            &project,
            track_id,
            &json!([{
                "kind": "setClipPlacementFade",
                "trackId": track_id.to_canonical_string(),
                "placementId": first.to_canonical_string(),
                "fadeInTicks": 4000
            }]),
        );
        assert_eq!(data["reason"], json!("clipFadeOutOfRange"));
        assert_eq!(data["placementId"], json!(first.to_canonical_string()));
        assert_eq!(data["trackId"], json!(track_id.to_canonical_string()));
        assert_eq!(
            data["received"],
            json!({"fadeInTicks": 4000, "fadeOutTicks": 200})
        );
    }

    #[test]
    fn batch_partial_out_of_range_fade_names_affected_members() {
        let (mut project, track_id, first, second) = project_with_fades();
        project
            .tracks
            .get_mut(&track_id)
            .expect("track")
            .clips
            .get_mut(&second)
            .expect("placement")
            .duration_ticks = 500;
        // Partial: only the short second placement is out of range
        // (200 + kept 400 > 500); the first fits (200 + kept 200).
        let data = attributed_fault(
            &project,
            track_id,
            &json!([{
                "kind": "setClipPlacementFade",
                "trackId": track_id.to_canonical_string(),
                "placementIds": [first.to_canonical_string(), second.to_canonical_string()],
                "fadeInTicks": 200
            }]),
        );
        assert_eq!(data["reason"], json!("clipFadeOutOfRange"));
        assert_eq!(data["placementId"], json!(second.to_canonical_string()));
        assert_eq!(data["batchField"], json!("placementIds"));
        assert_eq!(data["affectedIdCount"], json!(1));
        assert_eq!(
            data["affectedIdsSample"],
            json!([second.to_canonical_string()])
        );
        assert_eq!(data["received"], json!(second.to_canonical_string()));
        // Both members out of range: the aggregate names every affected id.
        let data = attributed_fault(
            &project,
            track_id,
            &json!([{
                "kind": "setClipPlacementFade",
                "trackId": track_id.to_canonical_string(),
                "placementIds": [first.to_canonical_string(), second.to_canonical_string()],
                "fadeInTicks": 4000
            }]),
        );
        assert_eq!(data["reason"], json!("opsValidationFailed"));
        let errors = data["errors"].as_array().expect("errors array");
        assert_eq!(errors.len(), 2);
        for (entry, placement) in errors.iter().zip([first, second]) {
            assert_eq!(entry["reason"], json!("clipFadeOutOfRange"));
            assert_eq!(entry["placementId"], json!(placement.to_canonical_string()));
            assert_eq!(entry["batchField"], json!("placementIds"));
            assert_eq!(entry["affectedIdCount"], json!(2));
            assert_eq!(
                entry["affectedIdsSample"],
                json!([first.to_canonical_string(), second.to_canonical_string()])
            );
            assert_eq!(entry["received"], json!(placement.to_canonical_string()));
        }
    }
}

#[cfg(test)]
mod lane_domain_disclosure_tests {
    use super::{compile, lane_domain_warnings, parse_ops};
    use serde_json::json;
    use yeban_model::{
        AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType,
        EntityId, Op, TrackV3, YebanProjectV1,
    };

    fn project_with_volume_points() -> (YebanProjectV1, EntityId) {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            ..TrackV3::default()
        };
        let target = AutomationTarget::TrackVolume { track_id };
        let mut lane = AutomationLane::implicit(target);
        for (tick, value) in [(0, -20.0), (960, 10.0)] {
            let id = EntityId::new();
            lane.points.insert(
                id,
                AutomationPoint {
                    id,
                    tick,
                    value,
                    curve: CurveType::default(),
                },
            );
        }
        track.automation_lanes.insert(target, lane);
        project.tracks.insert(track_id, track);
        (project, track_id)
    }

    fn set_lane(
        project: &YebanProjectV1,
        track_id: EntityId,
        lane: serde_json::Value,
    ) -> (AutomationLane, Vec<serde_json::Value>) {
        let parsed = parse_ops(&json!([{ "kind": "setAutomationLane", "lane": lane }]))
            .expect("setAutomationLane 可解析");
        let warnings = lane_domain_warnings(project, &track_id, &parsed);
        let compiled = compile(project, &track_id, &EntityId::default(), &parsed)
            .expect("setAutomationLane 可编译");
        let new_lane = compiled
            .iter()
            .find_map(|op| match op {
                Op::SetAutomationLane { new_lane, .. } => Some(new_lane.clone()),
                _ => None,
            })
            .expect("必须编译出 SetAutomationLane");
        (new_lane, warnings)
    }

    #[test]
    fn wide_volume_domain_clamp_is_disclosed_and_stored_clamped() {
        let (project, track_id) = project_with_volume_points();
        let (lane, warnings) = set_lane(
            &project,
            track_id,
            json!({ "lane": "TrackVolume", "domain": { "min": -1000, "max": 1000 } }),
        );
        let domain = lane.domain.expect("显式域落盘");
        assert_eq!((domain.min(), domain.max()), (-60.0, 24.0));
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["code"], json!("laneDomainClampedToNominal"));
        assert_eq!(warnings[0]["requestedDomain"]["min"], json!(-1000.0));
        assert_eq!(warnings[0]["effectiveDomain"]["max"], json!(24.0));
    }

    #[test]
    fn wide_pan_domain_clamp_is_disclosed() {
        let (project, track_id) = project_with_volume_points();
        let (lane, warnings) = set_lane(
            &project,
            track_id,
            json!({ "lane": "TrackPan", "domain": { "min": 0, "max": 2 } }),
        );
        let domain = lane.domain.expect("显式域落盘");
        assert_eq!((domain.min(), domain.max()), (0.0, 1.0));
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["code"], json!("laneDomainClampedToNominal"));
        assert_eq!(warnings[0]["lane"], json!("TrackPan"));
    }

    #[test]
    fn narrow_in_range_domain_is_honored_without_warning() {
        let (project, track_id) = project_with_volume_points();
        let (lane, warnings) = set_lane(
            &project,
            track_id,
            json!({ "lane": "TrackVolume", "domain": { "min": -30, "max": 12 } }),
        );
        let domain = lane.domain.expect("显式域落盘");
        assert_eq!((domain.min(), domain.max()), (-30.0, 12.0));
        assert!(
            warnings.is_empty(),
            "域内窄化且存量点在域内不得报警告: {warnings:?}"
        );
        let values: Vec<f32> = lane
            .points_in_tick_order()
            .iter()
            .map(|p| p.value)
            .collect();
        assert_eq!(values, vec![-20.0, 10.0]);
    }

    #[test]
    fn narrowing_domain_clamps_stock_points_and_discloses() {
        let (project, track_id) = project_with_volume_points();
        let (lane, warnings) = set_lane(
            &project,
            track_id,
            json!({ "lane": "TrackVolume", "domain": { "min": -10, "max": 0 } }),
        );
        let values: Vec<f32> = lane
            .points_in_tick_order()
            .iter()
            .map(|p| p.value)
            .collect();
        assert_eq!(values, vec![-10.0, 0.0], "存量点须钳到新域内");
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0]["code"],
            json!("laneDomainClampedExistingPoints")
        );
        assert_eq!(warnings[0]["clampedCount"], json!(2));
        assert_eq!(warnings[0]["clampedPoints"][0]["oldValue"], json!(-20.0));
        assert_eq!(warnings[0]["clampedPoints"][0]["newValue"], json!(-10.0));
        assert_eq!(warnings[0]["clampedPoints"][1]["oldValue"], json!(10.0));
        assert_eq!(warnings[0]["clampedPoints"][1]["newValue"], json!(0.0));
    }

    #[test]
    fn duplicate_remove_automation_point_in_batch_reports_point_not_found() {
        // ISS-MYBTIK6O-87850E：同批重复删同一点（同 tick 或同 pointId）
        // 必须与单条删缺失点一致地报 automationPointNotFound 并定位到
        // 第二条 op，不得退化成泛化 entityNotFound 模拟失败，更不得
        // 泄漏 EntityId(Ulid(decimal)) 调试模型；整批原子拒绝。
        let (project, track_id) = project_with_volume_points();
        let point_id = project.tracks[&track_id]
            .automation_lanes
            .values()
            .next()
            .expect("volume lane")
            .points
            .values()
            .find(|point| point.tick == 0)
            .expect("tick 0 point")
            .id;
        for address in [
            json!({ "lane": "TrackVolume", "tick": 0 }),
            json!({ "lane": "TrackVolume", "pointId": point_id.to_canonical_string() }),
        ] {
            let ops = parse_ops(&json!([
                { "kind": "removeAutomationPoint", "point": address },
                { "kind": "removeAutomationPoint", "point": address },
            ]))
            .expect("removeAutomationPoint 可解析");
            let fault = compile(&project, &track_id, &EntityId::default(), &ops)
                .expect_err("同批重复删除必须整批拒绝");
            let rendered = format!("{fault:?}");
            assert!(
                rendered.contains("\"automationPointNotFound\""),
                "重复删除须报 automationPointNotFound: {rendered}"
            );
            assert!(
                rendered.contains("\"opIndex\": Number(1)"),
                "重复删除须定位第二条 op: {rendered}"
            );
            assert!(
                !rendered.contains("Ulid(")
                    && !rendered.contains("\"entityNotFound\"")
                    && !rendered.contains("proposal simulation")
                    && !rendered.contains("音符操作模拟"),
                "重复删除不得泄漏内部模拟表示: {rendered}"
            );
        }
        // 同批删两个不同的点仍然合法，不得被重复判据误伤。
        let ops = parse_ops(&json!([
            { "kind": "removeAutomationPoint", "point": { "lane": "TrackVolume", "tick": 0 } },
            { "kind": "removeAutomationPoint", "point": { "lane": "TrackVolume", "tick": 960 } },
        ]))
        .expect("removeAutomationPoint 可解析");
        let compiled = compile(&project, &track_id, &EntityId::default(), &ops)
            .expect("同批删两个不同点必须可编译");
        assert_eq!(compiled.len(), 2);
    }

    fn project_with_track() -> (YebanProjectV1, EntityId) {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                ..TrackV3::default()
            },
        );
        (project, track_id)
    }

    fn apply_lane_payload(
        project: &YebanProjectV1,
        track_id: EntityId,
        lane: serde_json::Value,
    ) -> YebanProjectV1 {
        let parsed = parse_ops(&json!([{ "kind": "setAutomationLane", "lane": lane }]))
            .expect("setAutomationLane 可解析");
        let compiled = compile(project, &track_id, &EntityId::default(), &parsed)
            .expect("setAutomationLane 可编译");
        let mut simulated = project.clone();
        for op in &compiled {
            op.apply(&mut simulated)
                .expect("proposal simulation 必须接受 setAutomationLane");
        }
        simulated
    }

    #[test]
    fn all_default_payload_creates_lane_with_default_fields() {
        // ISS-MYAMCODH-E7C43E: schema 合法的最小/全默认载荷对不存在泳道
        // 必须与非默认路径一致地建泳道，而不是通用 CONFLICT。
        for lane in [
            json!({ "lane": "TrackPan" }),
            json!({ "lane": "TrackPan", "readEnabled": true }),
            json!({ "lane": "TrackPan", "writeMode": "Off" }),
            json!({ "lane": "TrackVolume" }),
            json!({ "lane": "MidiCc", "controller": 7, "channel": 0 }),
        ] {
            let (project, track_id) = project_with_track();
            let simulated = apply_lane_payload(&project, track_id, lane.clone());
            let lanes = &simulated.tracks[&track_id].automation_lanes;
            assert_eq!(lanes.len(), 1, "全默认载荷必须建出泳道: {lane}");
            let created = lanes.values().next().expect("泳道存在");
            assert!(created.read_enabled, "readEnabled 须为默认值 true: {lane}");
            assert_eq!(
                created.write_mode,
                AutomationWriteMode::Off,
                "writeMode 须为默认值 Off: {lane}"
            );
            assert!(created.domain.is_none(), "domain 须为默认值 None: {lane}");
            assert!(created.points.is_empty(), "新泳道无点: {lane}");
        }
    }

    #[test]
    fn empty_lane_read_enabled_false_to_true_applies() {
        // ISS-MXT09H1O-B6DC0C 同族: 空泳道 readEnabled false→true 的结果
        // 是全默认形状，同样不得被通用 CONFLICT 拒绝。
        let (mut project, track_id) = project_with_track();
        let target = AutomationTarget::TrackPan { track_id };
        let mut lane = AutomationLane::implicit(target);
        lane.read_enabled = false;
        project
            .tracks
            .get_mut(&track_id)
            .expect("track")
            .automation_lanes
            .insert(target, lane);
        let simulated = apply_lane_payload(
            &project,
            track_id,
            json!({ "lane": "TrackPan", "readEnabled": true }),
        );
        let updated = simulated.automation_lane(&target).expect("泳道必须仍存在");
        assert!(updated.read_enabled);
        assert_eq!(updated.write_mode, AutomationWriteMode::Off);
        assert!(updated.domain.is_none());
        assert!(updated.points.is_empty());
    }

    #[test]
    fn all_default_lane_removes_and_batch_inverse_is_exact() {
        let (project, track_id) = project_with_track();
        let created = apply_lane_payload(&project, track_id, json!({ "lane": "TrackPan" }));
        let removed = apply_lane_payload(
            &created,
            track_id,
            json!({ "lane": "TrackPan", "remove": true }),
        );
        assert!(
            removed.tracks[&track_id].automation_lanes.is_empty(),
            "全默认泳道必须可被 remove 取走"
        );

        // A6 场景: [建全默认泳道, 加点, 删点] 的逆批次必须精确回到原状。
        let target = AutomationTarget::TrackPan { track_id };
        let point = AutomationPoint {
            id: EntityId::new(),
            tick: 0,
            value: 0.0,
            curve: CurveType::default(),
        };
        let batch = Op::Batch {
            ops: vec![
                Op::SetAutomationLane {
                    target,
                    old_lane: None,
                    new_lane: AutomationLane::implicit(target),
                },
                Op::SetAutomationPoint {
                    target,
                    point_id: point.id,
                    old_point: None,
                    new_point: point,
                },
                Op::RemoveAutomationPoint {
                    target,
                    point_id: point.id,
                    previous_point: point,
                },
            ],
            description: "all-default lane batch".to_owned(),
        };
        let mut simulated = project.clone();
        batch.apply(&mut simulated).expect("批次必须可施加");
        batch
            .apply_inverse(&mut simulated)
            .expect("逆批次必须可施加");
        assert_eq!(simulated, project, "逆批次后须逐位回到原状");
    }

    #[test]
    fn inverted_domain_is_still_rejected_loudly() {
        let fault = parse_ops(&json!([{
            "kind": "setAutomationLane",
            "lane": { "lane": "TrackVolume", "domain": { "min": 10, "max": -10 } }
        }]))
        .expect_err("倒置域必须拒绝");
        assert!(format!("{fault:?}").contains("domainMinGreaterThanMax"));
    }
}

#[cfg(test)]
mod name_guard_tests {
    use super::parse_ops;
    use serde_json::json;
    use yeban_model::EntityId;
    use yeban_model::project::{SectionV3, TrackV3, YebanProjectV1};

    #[test]
    fn empty_section_and_scene_updates_are_rejected() {
        let section_fault = parse_ops(&json!([{
            "kind": "setSection",
            "section": {"sectionId": "01ARZ3NDEKTSV4RRFFQ69G5FAV"}
        }]))
        .expect_err("empty section update must be rejected");
        assert!(format!("{section_fault:?}").contains("sectionPatchIsEmpty"));
        let scene_fault = parse_ops(&json!([{
            "kind": "setScene",
            "scene": {"sceneId": "01ARZ3NDEKTSV4RRFFQ69G5FAV"}
        }]))
        .expect_err("empty scene update must be rejected");
        assert!(format!("{scene_fault:?}").contains("scenePatchIsEmpty"));
    }

    #[test]
    fn duplicate_track_and_section_names_are_rejected() {
        use super::{NoteOp, SectionPatch, validate_batch_final_uniqueness};
        let mut project = YebanProjectV1::default();
        let track_a = EntityId::new();
        let track_b = EntityId::new();
        for (id, name) in [(track_a, "Alpha"), (track_b, "Beta")] {
            project.tracks.insert(
                id,
                TrackV3 {
                    id,
                    name: name.to_owned(),
                    ..TrackV3::default()
                },
            );
        }
        let rename = |track_id, new_name: &str| NoteOp::SetTrackName {
            track_id,
            old_name: String::new(),
            new_name: new_name.to_owned(),
        };
        // 同批同新名、单条撞既有都拒；互换与改成未占用名合法。
        assert!(
            validate_batch_final_uniqueness(
                &project,
                &[rename(track_a, "Shared"), rename(track_b, "Shared")]
            )
            .is_err()
        );
        assert!(validate_batch_final_uniqueness(&project, &[rename(track_a, "Beta")]).is_err());
        assert!(
            validate_batch_final_uniqueness(
                &project,
                &[rename(track_a, "Beta"), rename(track_b, "Alpha")]
            )
            .is_ok()
        );
        assert!(validate_batch_final_uniqueness(&project, &[rename(track_a, "Other")]).is_ok());

        let section_a = EntityId::new();
        let section_b = EntityId::new();
        for (id, name, start_tick) in [(section_a, "Intro", 0), (section_b, "Verse", 960)] {
            project.sections.insert(
                id,
                SectionV3 {
                    id,
                    name: name.to_owned(),
                    start_tick,
                    end_tick: start_tick + 960,
                    color: None,
                },
            );
        }
        let rename_section = |section_id, name: &str| NoteOp::SetSection {
            section_id,
            create: false,
            patch: SectionPatch {
                name: Some(name.to_owned()),
                start_tick: None,
                end_tick: None,
                color: None,
            },
        };
        assert!(
            validate_batch_final_uniqueness(
                &project,
                &[
                    rename_section(section_a, "Shared"),
                    rename_section(section_b, "Shared")
                ]
            )
            .is_err()
        );
        assert!(
            validate_batch_final_uniqueness(
                &project,
                &[
                    rename_section(section_a, "Verse"),
                    rename_section(section_b, "Intro")
                ]
            )
            .is_ok()
        );
    }

    #[test]
    fn quantize_collision_warnings_discloses_dropped_same_pitch_duplicates() {
        use super::{MidiNote, NoteOp, quantize_collision_warnings};
        use std::collections::BTreeMap;
        let mut project = YebanProjectV1::default();
        let clip_id = EntityId::new();
        let n1 = MidiNote::new(EntityId::new(), 10, 60, 120);
        let n2 = MidiNote::new(EntityId::new(), 25, 60, 120);
        let n3 = MidiNote::new(EntityId::new(), 10, 64, 120);
        let mut notes = BTreeMap::new();
        notes.insert(n1.id, n1);
        notes.insert(n2.id, n2);
        notes.insert(n3.id, n3);
        project.clip_pool.insert(
            clip_id,
            yeban_model::ClipPoolEntry {
                id: clip_id,
                name: "Collision".to_owned(),
                content: yeban_model::ClipContent::Midi { notes },
            },
        );
        let empty_sel = super::NoteSelectionFilter {
            note_ids: None,
            start_tick: None,
            end_tick: None,
        };
        let colliding = [NoteOp::QuantizeClip {
            grid_ticks: 240,
            strength_permille: 1000,
            swing_permille: 0,
            selection: empty_sel.clone(),
        }];
        let warnings = quantize_collision_warnings(&project, &clip_id, &colliding);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["code"], "quantizeCollisionDropped");
        assert_eq!(warnings[0]["droppedCount"], 1);
        assert_eq!(warnings[0]["keptCount"], 2);

        let no_collision = [NoteOp::QuantizeClip {
            grid_ticks: 10,
            strength_permille: 1000,
            swing_permille: 0,
            selection: empty_sel,
        }];
        assert!(quantize_collision_warnings(&project, &clip_id, &no_collision).is_empty());
    }

    #[test]
    fn folder_track_mute_and_solo_cascade_to_nested_descendants() {
        use super::{NoteOp, TrackFlag, compile_with_param_echoes_and_sim};
        let mut project = yeban_model::samples::default_project();
        let master_id = project.master_bus_track_id;
        let folder_id = EntityId::new();
        let sub_folder_id = EntityId::new();
        let leaf_id = EntityId::new();
        let sibling_id = EntityId::new();
        for (id, kind, name, folder) in [
            (folder_id, yeban_model::TrackKind::AuxReturn, "Drums", None),
            (
                sub_folder_id,
                yeban_model::TrackKind::AuxReturn,
                "Toms",
                Some(folder_id),
            ),
            (
                leaf_id,
                yeban_model::TrackKind::Audio,
                "Tom 1",
                Some(sub_folder_id),
            ),
            (sibling_id, yeban_model::TrackKind::Audio, "Bass", None),
        ] {
            project.tracks.insert(
                id,
                yeban_model::TrackV3 {
                    id,
                    name: name.to_owned(),
                    kind,
                    folder_id: folder,
                    ..yeban_model::TrackV3::default()
                },
            );
        }
        let dummy_clip = EntityId::new();

        let (mute_ops, _, sim_mute, _) = compile_with_param_echoes_and_sim(
            &project,
            &folder_id,
            &dummy_clip,
            &[NoteOp::SetTrackFlag {
                flag: TrackFlag::Mute,
                value: true,
                track_id: Some(folder_id),
            }],
            |_, _| false,
        )
        .expect("compile folder mute");
        assert_eq!(mute_ops.len(), 3);
        let sim_mute = sim_mute.expect("simulated project");
        assert!(sim_mute.tracks[&folder_id].mute);
        assert!(sim_mute.tracks[&sub_folder_id].mute);
        assert!(sim_mute.tracks[&leaf_id].mute);
        assert!(!sim_mute.tracks[&sibling_id].mute);
        assert!(!sim_mute.tracks[&master_id].mute);

        let (solo_ops, _, sim_solo, _) = compile_with_param_echoes_and_sim(
            &project,
            &folder_id,
            &dummy_clip,
            &[NoteOp::SetTrackFlag {
                flag: TrackFlag::Solo,
                value: true,
                track_id: Some(folder_id),
            }],
            |_, _| false,
        )
        .expect("compile folder solo");
        assert_eq!(solo_ops.len(), 3);
        let sim_solo = sim_solo.expect("simulated project");
        assert!(sim_solo.tracks[&folder_id].solo);
        assert!(sim_solo.tracks[&sub_folder_id].solo);
        assert!(sim_solo.tracks[&leaf_id].solo);
        assert!(!sim_solo.tracks[&sibling_id].solo);

        let (single_ops, _, _, _) = compile_with_param_echoes_and_sim(
            &project,
            &sibling_id,
            &dummy_clip,
            &[NoteOp::SetTrackFlag {
                flag: TrackFlag::Mute,
                value: true,
                track_id: Some(sibling_id),
            }],
            |_, _| false,
        )
        .expect("compile leaf mute");
        assert_eq!(single_ops.len(), 1);
    }
}

#[cfg(test)]
mod batch_ids_limit_tests {
    use super::{
        MAX_BATCH_IDS, parse_ops, parse_placement_ids, require_placement_id, resolve_batch_move,
    };
    use crate::domain::error::Fault;
    use serde_json::json;
    use yeban_model::{EntityId, YebanProjectV1};

    const VALID_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

    /// ISS-MY9ZCNQX-A87716：多选 id 列表超上限必须响亮拒绝（不再
    /// 无界展开楔死会话）；恰在上限内仍可解析。
    #[test]
    fn batch_id_lists_over_limit_are_rejected_loudly() {
        let over = vec![VALID_ULID; MAX_BATCH_IDS + 1];
        for ops in [
            json!([{ "kind": "setTrackMute", "trackIds": over, "value": true }]),
            json!([{ "kind": "setTrackSolo", "trackIds": over, "value": true }]),
            json!([{
                "kind": "setClipPlacementFade",
                "trackId": VALID_ULID,
                "placementIds": over,
                "fadeInTicks": 10
            }]),
            json!([{
                "kind": "deleteRange",
                "startTick": 0,
                "endTick": 960,
                "trackIds": over
            }]),
        ] {
            let fault = parse_ops(&ops).expect_err("超上限批量 id 必须拒绝");
            let text = format!("{fault:?}");
            assert!(text.contains("1024"), "拒绝必须点名上限 1024: {text:.300}");
        }
        // 恰在上限内（各 id 互异）仍可解析。
        let at_limit: Vec<String> = (0..MAX_BATCH_IDS)
            .map(|index| {
                yeban_model::ids::deterministic_id(&format!("batch-limit-{index}"))
                    .to_canonical_string()
            })
            .collect();
        parse_ops(&json!([{ "kind": "setTrackMute", "trackIds": at_limit, "value": true }]))
            .expect("上限内批量 id 必须可解析");
        // 批量 placement move 同上限。
        let object = json!({
            "kind": "move",
            "placementIds": vec![VALID_ULID; MAX_BATCH_IDS + 1],
            "deltaTick": 480
        });
        let fault = resolve_batch_move(
            &YebanProjectV1::default(),
            object.as_object().expect("object"),
            &EntityId::default(),
            &EntityId::default(),
            480,
            None,
            crate::locale::Locale::default(),
        )
        .expect_err("批量 move 超上限必须拒绝");
        assert!(
            format!("{fault:?}").contains("batchTooLarge"),
            "批量 move 拒绝必须点名 batchTooLarge: {fault:?}"
        );
    }

    /// ISS-MYC0704N-55ECA5：批量 remove 的非法 `placementIds` 元素超长时
    /// 错误回执不得无界回显原值（曾 50k 输入 → 252KB 响应、原值出现
    /// 5 次）；须与标量 `placementId` 同口径有界截断，拒绝语义不变。
    #[test]
    fn batch_placement_ids_overlong_element_echo_is_bounded() {
        let overlong = "Y".repeat(50_000);
        let object = json!({ "kind": "remove", "placementIds": [overlong] });
        let fault = parse_placement_ids(
            object.as_object().expect("object"),
            crate::locale::Locale::default(),
            "remove",
        )
        .expect_err("超长非法 placementIds 元素必须拒绝");
        let Fault::Domain { message, data, .. } = &fault else {
            panic!("必须是领域失败: {fault:?}");
        };
        let data = data.as_ref().expect("错误必须带 data");
        assert_eq!(data["reason"], json!("invalidPlacementId"));
        assert_eq!(data["stateChanged"], json!(false));
        // 完整原值不得出现在 message / data 任一处；总长度须披露。
        let rendered = format!("{message}{data}");
        assert!(
            !rendered.contains(&overlong),
            "完整超长原值不得回显 (message {} 字符)",
            message.chars().count()
        );
        assert!(
            message.contains("50000 chars total"),
            "message 必须披露总长度: {message}"
        );
        assert!(
            message.chars().count() < 400,
            "message 必须有界, 实际 {} 字符",
            message.chars().count()
        );
        let echoed = data["placementId"].as_str().expect("placementId 是字符串");
        assert!(
            echoed.chars().count() < 100 && echoed.contains("50000 chars total"),
            "data.placementId 必须有界截断: {echoed}"
        );
        assert!(
            data.to_string().chars().count() < 1000,
            "data 整体必须有界, 实际 {} 字符",
            data.to_string().chars().count()
        );
        // 标量 placementId 同输入同口径：有界且披露总长度。
        let scalar = json!({ "placementId": overlong });
        let scalar_fault = require_placement_id(scalar.as_object().expect("object"), "remove")
            .expect_err("超长非法标量 placementId 必须拒绝");
        let Fault::Domain {
            message: scalar_message,
            ..
        } = &scalar_fault
        else {
            panic!("必须是领域失败: {scalar_fault:?}");
        };
        assert!(!scalar_message.contains(&overlong));
        assert!(scalar_message.contains("50000 chars total"));
        assert!(scalar_message.chars().count() < 400);
        // 同函数兄弟回显点：placementIds 非数组（超长字符串）与
        // 元素非字符串（超长嵌套值）同样有界。
        for bad in [
            json!({ "kind": "remove", "placementIds": overlong }),
            json!({ "kind": "remove", "placementIds": [[overlong]] }),
        ] {
            let fault = parse_placement_ids(
                bad.as_object().expect("object"),
                crate::locale::Locale::default(),
                "remove",
            )
            .expect_err("畸形 placementIds 必须拒绝");
            let rendered = format!("{fault:?}");
            assert!(
                !rendered.contains(&overlong),
                "兄弟回显点不得回显完整原值 ({} 字符)",
                rendered.chars().count()
            );
            assert!(
                rendered.chars().count() < 2000,
                "兄弟回显点必须有界, 实际 {} 字符",
                rendered.chars().count()
            );
        }
    }

    /// ISS-MY9VVMPH-EF2034：5 个多选 op 的 unknown-field 错误，
    /// supportedFields 必须包含实际可用的复数字段。
    #[test]
    fn batch_unknown_field_supported_fields_include_batch_key() {
        let cases = [
            (
                json!([{
                    "kind": "setClipPlacementFade",
                    "trackId": VALID_ULID,
                    "placementIds": [VALID_ULID],
                    "fadeInTicks": 10,
                    "bogus": 1
                }]),
                "placementIds",
            ),
            (
                json!([{
                    "kind": "setClipPlacementMuted",
                    "trackId": VALID_ULID,
                    "placementIds": [VALID_ULID],
                    "muted": true,
                    "bogus": 1
                }]),
                "placementIds",
            ),
            (
                json!([{
                    "kind": "setClipPlacementSolo",
                    "trackId": VALID_ULID,
                    "placementIds": [VALID_ULID],
                    "solo": true,
                    "bogus": 1
                }]),
                "placementIds",
            ),
            (
                json!([{ "kind": "setTrackMute", "trackIds": [VALID_ULID], "value": true, "bogus": 1 }]),
                "trackIds",
            ),
            (
                json!([{ "kind": "setTrackSolo", "trackIds": [VALID_ULID], "value": true, "bogus": 1 }]),
                "trackIds",
            ),
        ];
        for (ops, batch_key) in cases {
            let fault = parse_ops(&ops).expect_err("bogus 字段必须拒绝");
            let Fault::Domain { data, .. } = &fault else {
                panic!("必须是领域失败: {fault:?}");
            };
            let supported = data
                .as_ref()
                .and_then(|data| {
                    data.get("supportedFields")
                        .or_else(|| data.get("supportedFlagFields"))
                        .or_else(|| {
                            data.get("errors")
                                .and_then(|errors| errors.get(0))
                                .and_then(|first| first.get("supportedFields"))
                        })
                })
                .and_then(|fields| fields.as_array())
                .unwrap_or_else(|| panic!("错误必须带 supportedFields: {fault:?}"));
            assert!(
                supported
                    .iter()
                    .any(|field| field.as_str() == Some(batch_key)),
                "supportedFields 必须包含 {batch_key}: {supported:?}"
            );
        }
    }
}

#[cfg(test)]
mod track_delay_tune_locale_tests {
    use super::{Fault, Locale, compile_with_param_echoes_and_sim_attributed_locale, parse_ops};
    use serde_json::json;
    use yeban_model::{EntityId, TrackV3, YebanProjectV1};

    #[test]
    fn t20270101_delay_tune_detail_follows_locale() {
        // T-FIX-2020902: delay/tune out-of-range detail must be localized
        // (was Chinese context + English ModelError) with structured bounds.
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                ..TrackV3::default()
            },
        );
        for (ops, zh, en, reason) in [
            (
                json!([{"kind": "setTrackDelay", "delayMs": 200.0}]),
                "轨延时 9600 采样超出 -4800..=4800",
                "track delay 9600 samples out of range -4800..=4800",
                "trackDelayOutOfRange",
            ),
            (
                json!([{"kind": "setTrackTune", "tuneCents": 150.0}]),
                "轨调律偏移 150 音分超出 -100..=100",
                "track tune 150 cents out of range -100..=100",
                "trackTuneOutOfRange",
            ),
        ] {
            let note_ops = parse_ops(&ops).expect("ops parse");
            for (locale, expected) in [(Locale::ZhCn, zh), (Locale::EnUs, en)] {
                let fault = compile_with_param_echoes_and_sim_attributed_locale(
                    &project,
                    &track_id,
                    &EntityId::default(),
                    &note_ops,
                    &[],
                    |_, _| false,
                    locale,
                )
                .expect_err("out of range rejected");
                let Fault::Domain { message, data, .. } = &fault else {
                    panic!("domain fault: {fault:?}");
                };
                assert_eq!(message, expected, "{fault:?}");
                let data = data.as_ref().expect("structured data");
                assert_eq!(data["reason"], json!(reason), "{data}");
                assert!(data["min"].is_number() && data["max"].is_number(), "{data}");
            }
        }
    }
}
