//! 数据模型错误类型。

use thiserror::Error;

use crate::automation::{NOMINAL_GAIN_MAX_DB, NOMINAL_GAIN_MIN_DB};
use crate::ids::{AssetHash, EntityId};
use crate::project::{RoutingKind, TrackKind};

/// 把闭合环路径渲染成可读的规范 ULID 文本链（`a -> b -> a`）。
pub(crate) fn format_cycle_path(path: &[EntityId]) -> String {
    path.iter()
        .map(EntityId::to_canonical_string)
        .collect::<Vec<_>>()
        .join(" -> ")
}

/// `yeban-model` 的统一错误类型。
#[derive(Debug, Error, PartialEq)]
pub enum ModelError {
    /// MIDI 音高越界 (允许 0..=127)。
    #[error("pitch {value} out of range 0..=127")]
    PitchOutOfRange {
        /// 实际收到的音高值。
        value: u16,
    },

    /// 力度越界 (允许 0..=127)。
    #[error("velocity {value} out of range 0..=127")]
    VelocityOutOfRange {
        /// 实际收到的力度值。
        value: u16,
    },

    /// MIDI 片段的摆放带了音频 fade（T-FIX-443：MIDI 没有音频采样，fade 只能是
    #[error("midi placement {placement} carries audio fade ticks")]
    ClipFadeOnMidiPlacement {
        /// 出问题的摆放身份。
        placement: crate::ids::EntityId,
    },

    /// MIDI 片段的摆放带了音频素材内起点（T-FIX-636：MIDI 没有音频采样，
    #[error("midi placement {placement} carries an audio source start offset")]
    ClipSourceStartOnMidiPlacement {
        /// 出问题的摆放身份。
        placement: crate::ids::EntityId,
    },

    /// MIDI 通道越界 (允许 0..=15)。
    #[error("note channel {channel} out of range 0..=15")]
    NoteChannelOutOfRange {
        /// 实际收到的通道号。
        channel: u8,
    },

    /// MIDI Program Change 音色号越界 (允许 0..=127)。
    #[error("midi program {value} out of range 0..=127")]
    MidiProgramOutOfRange {
        /// 实际收到的音色号。
        value: u8,
    },

    /// 循环终点超过摆放时长（或起点落在摆放范围外）。
    #[error("clip loop {start_tick}..{end_tick} ticks outside placement duration {duration_ticks}")]
    ClipLoopOutOfRange {
        /// 循环起点 tick。
        start_tick: u64,
        /// 循环终点 tick。
        end_tick: u64,
        /// 摆放时长 tick。
        duration_ticks: u64,
    },

    /// 段落区间与另一段落重叠。
    #[error("section {section} overlaps existing section {existing}")]
    SectionOverlap {
        /// 新段落身份。
        section: crate::ids::EntityId,
        /// 重叠的既有段落身份。
        existing: crate::ids::EntityId,
    },

    /// 同一 tick 已存在播放标记。
    #[error("playback marker tick {tick} already occupied")]
    PlaybackMarkerTickOccupied {
        /// 已被占用的 tick。
        tick: u64,
    },

    /// 播放标记名称与另一标记重名（T-FIX-2020635）。
    #[error("playback marker label already used at tick {tick}: {label}")]
    PlaybackMarkerLabelDuplicate {
        /// 冲突的既有标记 tick。
        tick: u64,
        /// 重名标签（有界回显，至多 64 字符）。
        label: String,
    },

    /// 播放标记名称超长（T-FIX-2020635）。
    #[error("playback marker label too long: {chars} chars, max {max}")]
    PlaybackMarkerLabelTooLong {
        /// 实际字符数。
        chars: usize,
        /// 上限字符数。
        max: usize,
    },

    /// 概率字段越界 (允许 0.0..=1.0，且必须有限)。
    #[error(
        "probability {value} out of range {:?}..={:?}",
        crate::music::PROBABILITY_MIN,
        crate::music::PROBABILITY_MAX
    )]
    ProbabilityOutOfRange {
        /// 实际收到的概率值。
        value: f32,
    },

    /// ratchet 连击数越界 (允许 1..=16)。
    #[error(
        "ratchet {value} out of range {}..={}",
        crate::music::RATCHET_MIN,
        crate::music::RATCHET_MAX
    )]
    RatchetOutOfRange {
        /// 实际收到的连击数。
        value: u8,
    },

    /// 微时值偏移越界 (允许 -240..=240 tick，即 ±1/16 音符 @960 PPQ)。
    #[error(
        "micro timing {value} ticks out of range -{max}..={max}",
        max = crate::music::MICRO_TIMING_MAX_ABS
    )]
    MicroTimingOutOfRange {
        /// 实际收到的 tick 偏移。
        value: i32,
    },

    /// 轨延时越界（允许 -4800..=4800 采样，即 48 kHz 下 ±100 ms）。
    #[error(
        "track delay {value} samples out of range -{max}..={max}",
        max = crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES
    )]
    TrackDelayOutOfRange {
        /// 实际收到的采样偏移。
        value: i32,
    },

    /// 轨调律偏移越界（允许 -100..=100 音分）。
    #[error(
        "track tune {value} cents out of range -{max}..={max}",
        max = crate::music::TRACK_TUNE_MAX_ABS_CENTS
    )]
    TrackTuneOutOfRange {
        /// 实际收到的音分偏移。
        value: f64,
    },

    /// 逐音微分音偏移越界（允许 -1200..=1200 音分）。
    #[error(
        "note detune {value} cents out of range -{max}..={max}",
        max = crate::music::NOTE_DETUNE_CENTS_MAX_ABS
    )]
    NoteDetuneOutOfRange {
        /// 实际收到的音分偏移。
        value: f64,
    },

    /// 片段偏移越界（允许 -4800..=4800 采样，即 48 kHz 下 ±100 ms）。
    #[error(
        "clip offset {value} samples out of range -{max}..={max}",
        max = crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES
    )]
    ClipOffsetOutOfRange {
        /// 实际收到的采样偏移。
        value: i32,
    },

    /// 预备小节数越界（合法域 `0..=MAX_COUNT_IN_BARS`，预备拍只数 0/1/2 小节）。
    #[error(
        "count-in bars {value} out of range 0..={max}",
        max = crate::project::MAX_COUNT_IN_BARS
    )]
    CountInBarsOutOfRange {
        /// 实际收到的预备小节数。
        value: u8,
    },

    /// 摆放的淡入淡出时长越界（T-FIX-374）。
    #[error(
        "clip fade in {fade_in_ticks} / out {fade_out_ticks} ticks invalid for duration {duration_ticks}"
    )]
    ClipFadeOutOfRange {
        /// 收到的淡入时长（0 表示该字段缺省）。
        fade_in_ticks: u64,
        /// 收到的淡出时长（0 表示该字段缺省）。
        fade_out_ticks: u64,
        /// 摆放时值。
        duration_ticks: u64,
    },

    /// 音频片段弹性拉伸比越界（合法域见 [`crate::music::AUDIO_CLIP_STRETCH_MIN`] /
    #[error(
        "audio clip stretch ratio {value} out of range {}..={}",
        crate::music::AUDIO_CLIP_STRETCH_MIN,
        crate::music::AUDIO_CLIP_STRETCH_MAX
    )]
    AudioClipStretchOutOfRange {
        /// 实际收到的拉伸比。
        value: f32,
    },

    /// 音频片段带非恒等弹性参数，但存在**开启循环**的摆放。
    #[error(
        "audio clip transform on looping placement {placement}: disable loop or reset stretch/pitch/reverse"
    )]
    AudioClipTransformOnLoopingPlacement {
        /// 冲突的摆放身份。
        placement: EntityId,
    },

    /// 音频片段音高移动越界（合法域 ±[`crate::music::AUDIO_CLIP_PITCH_MAX_ABS_CENTS`] 音分）。
    #[error(
        "audio clip pitch shift {value} cents out of range -{max}..={max}",
        max = crate::music::AUDIO_CLIP_PITCH_MAX_ABS_CENTS
    )]
    AudioClipPitchOutOfRange {
        /// 实际收到的音分偏移。
        value: f32,
    },

    /// 弯音曲线的 tick 不**严格**升序（同一 tick 出现两次也算）。
    #[error("pitch bend ticks are not strictly ascending: {previous} then {tick}")]
    PitchBendTicksNotAscending {
        /// 前一个（本来应当更小的）tick。
        previous: u64,
        /// 违反升序的当前 tick。
        tick: u64,
    },

    /// 弯音曲线的 `cents` 越界 (允许 -1200..=1200，即 ±1 个八度)。
    #[error("pitch bend {value} cents out of range -1200..=1200 (at tick {tick})")]
    PitchBendCentsOutOfRange {
        /// 实际收到的 `cents`（`i16` 提升到 `i32`，与 [`Self::MicroTimingOutOfRange`] 同口径）。
        value: i32,
        /// 该点所在的 tick。
        tick: u64,
    },

    /// 要删除的弯音点在该 tick 不存在（绕过 validate 直接 apply 注入时响亮拒绝，不 panic）。
    #[error("pitch bend point not found at tick {tick}")]
    PitchBendPointNotFound {
        /// 找不到弯音点的 tick。
        tick: u64,
    },

    /// 歌词行文本为空：LRC 行没有落点，是退化数据。
    #[error("lyric line at tick {start_tick} has empty text")]
    LyricTextEmpty {
        /// 该行的起始 tick。
        start_tick: u64,
    },

    /// 歌词时间轴的 `start_tick` 不**严格**升序（同一 tick 两行词在 LRC 里是同一时间戳
    #[error("lyric start ticks are not strictly ascending: {previous} then {start_tick}")]
    LyricStartNotAscending {
        /// 前一个（本来应当更小的）tick。
        previous: u64,
        /// 违反升序的当前 tick。
        start_tick: u64,
    },

    /// 歌词行 tick 换算不成秒（病态 BPM —— 已校验的工程不会走到这里）。
    #[error("lyric tick {tick} cannot be converted to seconds")]
    LyricTimeConversionFailed {
        /// 换算失败的 tick。
        tick: u64,
    },

    /// 时长为零：音符必须有正时长。
    #[error("duration must be non-zero")]
    ZeroDuration,

    /// 哈希字符串不是 64 位小写十六进制 SHA-256。
    #[error("`{value}` is not a 64-char lowercase hex SHA-256 digest")]
    InvalidHash {
        /// 实际收到的字符串。
        value: String,
    },

    /// `EntityId` 文本不是合法的 26 字符 Crockford Base32 ULID。
    #[error("`{value}` is not a valid 26-char Crockford Base32 ULID")]
    InvalidEntityId {
        /// 实际收到的字符串。
        value: String,
    },

    /// 文档 schema 版本低于本读取器支持的下界（0 / 伪造旧文件不得进入反序列化）。
    #[error("document schema_version {found} is below the minimum supported {required}")]
    SchemaVersionTooOld {
        /// 文档声明的 schema 版本。
        found: u32,
        /// 本读取器支持的最低版本。
        required: u32,
    },

    /// 文档 schema 版本高于本读取器支持的上限，必须拒绝而不是猜测。
    #[error("document schema_version {found} is newer than supported {supported}")]
    SchemaVersionTooNew {
        /// 文档声明的版本。
        found: u32,
        /// 本读取器支持的最大版本。
        supported: u32,
    },

    /// 文档 schema 版本低于 `min_reader_version`，读取器太旧。
    #[error("document requires reader >= {required}, this reader is {actual}")]
    ReaderTooOld {
        /// 文档要求的读取器版本。
        required: u32,
        /// 本读取器版本。
        actual: u32,
    },

    /// 速度 (BPM) 越界 (允许 20.0..=999.0，且必须有限)。
    #[error("bpm {value} out of range 20.0..=999.0")]
    BpmOutOfRange {
        /// 实际收到的速度值。
        value: f64,
    },

    /// 速度或拍号映射点的 tick 必须大于 0 (tick 0 由顶层 `bpm`/`time_signature` 承载)。
    #[error("tempo and time signature map point tick must be greater than 0, got {tick}")]
    TempoMapZeroTick {
        /// 违规的 tick 值（通常为 0）。
        tick: u64,
    },

    /// 拍号分子越界 (允许 1..=32)。
    #[error("time signature numerator {value} out of range 1..=32")]
    TimeSignatureNumeratorOutOfRange {
        /// 实际收到的分子。
        value: u8,
    },

    /// 拍号分母不在允许集合 `{1,2,4,8,16,32}` 中。
    #[error("time signature denominator {value} is not one of 1,2,4,8,16,32")]
    TimeSignatureDenominatorUnsupported {
        /// 实际收到的分母。
        value: u8,
    },

    /// 调号升降号数量越界 (允许 -7..=7)。
    #[error("key signature sharps_flats {value} out of range -7..=7")]
    KeySignatureSharpsFlatsOutOfRange {
        /// 实际收到的升降号数量。
        value: i8,
    },

    /// 采样率不在规范允许集合 `{44100,48000,88200,96000,192000}` 中。
    #[error("sample rate {value} is not one of 44100,48000,88200,96000,192000")]
    SampleRateUnsupported {
        /// 实际收到的采样率 (Hz)。
        value: u32,
    },

    /// 缓冲区长度不在规范允许集合 `{64,128,256,512,1024}` 中。
    #[error("block size {value} is not one of 64,128,256,512,1024")]
    BlockSizeUnsupported {
        /// 实际收到的缓冲区长度 (frames)。
        value: u32,
    },

    /// 浮点字段不是有限值 (`NaN` / `±Inf` 一律拒绝：它们无法确定性地序列化)。
    #[error("{field} must be finite, got {value}")]
    NonFiniteValue {
        /// 字段名 (规范字段路径)。
        field: &'static str,
        /// 实际收到的值。
        value: f64,
    },

    /// 声相越界 (允许 -1.0..=1.0)。
    #[error("pan {value} out of range -1.0..=1.0")]
    PanOutOfRange {
        /// 实际收到的声相值。
        value: f32,
    },

    /// 推子类增益 (音轨音量 / 发送增益) 越界。
    #[error("gain {value} dB out of range {NOMINAL_GAIN_MIN_DB}..={NOMINAL_GAIN_MAX_DB}")]
    GainOutOfRange {
        /// 实际收到的增益值 (dB)。
        value: f32,
    },

    /// 逐件链组数越界 (允许至多 [`crate::project::MAX_LANE_CHAINS_PER_TRACK`] 组)。
    #[error("lane chain count {count} exceeds maximum {max}")]
    LaneChainCountOutOfRange {
        /// 实际收到的组数。
        count: usize,
        /// 允许的最大组数。
        max: usize,
    },

    /// 逐件链的键组为空 (一组必须至少含一个 GM 键)。
    #[error("lane chain `{name}` has an empty key group")]
    LaneChainKeysEmpty {
        /// 出问题那一组的组名。
        name: String,
    },

    /// 逐件链的键组未按严格升序排列 (规范化形态要求组内升序、无重复；
    #[error("lane chain `{name}` keys are not strictly ascending")]
    LaneChainKeysNotAscending {
        /// 出问题那一组的组名。
        name: String,
    },

    /// 两个逐件链组声明了同一个键 (一个键只能属于一条逐件链)。
    #[error("lane chain key {key} is claimed by more than one group")]
    LaneChainKeyOverlap {
        /// 被重复声明的键。
        key: u8,
    },

    /// 逐件链组未按首键升序排列 (规范化形态要求组序确定)。
    #[error("lane chains are not ordered by their first key")]
    LaneChainsNotOrdered,

    /// 逐件链里的设备带非零延迟 (逐件分支不做 PDC，延迟设备必须响亮拒绝，
    #[error(
        "lane chain `{name}` device `{device}` declares latency {latency} samples; lane branches do not compensate latency"
    )]
    LaneChainDeviceLatency {
        /// 出问题那一组的组名。
        name: String,
        /// 出问题那台设备的身份。
        device: EntityId,
        /// 设备声明的延迟 (采样点)。
        latency: u32,
    },

    /// 逐件链声相越界 (允许 -1.0..=1.0)。
    #[error("lane chain `{name}` pan {value} out of range -1.0..=1.0")]
    LaneChainPanOutOfRange {
        /// 出问题那一组的组名。
        name: String,
        /// 实际收到的声相值。
        value: f32,
    },

    /// 逐件链增益越界 (允许 -60.0..=24.0 dB，与
    #[error("lane chain `{name}` gain {value} dB out of range -60.0..=24.0")]
    LaneChainGainOutOfRange {
        /// 出问题那一组的组名。
        name: String,
        /// 实际收到的增益值 (dB)。
        value: f32,
    },

    /// 路由边带了逐件 lane 端点，但边的类型不是侧链（逐件＋侧链期 4：
    #[error("routing edge `{edge}` carries lane endpoints but is not a sidechain edge")]
    RoutingLaneEndpointsOnNonSidechain {
        /// 出问题那条边的身份。
        edge: EntityId,
    },

    /// 侧链键源是总线（辅助返回 / 主总线）：**只有音轨能当键源**。
    #[error("sidechain key source `{bus}` is a bus; only audio/MIDI tracks may drive a sidechain")]
    SidechainSourceIsBus {
        /// 被当作键源的总线身份。
        bus: EntityId,
    },

    /// 侧链键输入自环（T-FIX-2020530）：源与目的是同一节点时检波器会
    /// 把自己的输出当键，边语义无定义，连接阶段必须响亮拒绝。
    #[error(
        "sidechain edge `{edge}` is a self-loop on `{node}`; sidechain source and destination must be different nodes"
    )]
    SidechainSelfLoop {
        /// 出问题那条边的身份。
        edge: EntityId,
        /// 同时作为源与目的的节点身份。
        node: EntityId,
    },

    /// 侧链目的是主总线（T-FIX-2017251，裁决 4581 B2）：键输入只能喂音轨 /
    /// 辅助返回的检波器，喂 Master 没有求值落点，必须响亮拒绝。
    #[error(
        "sidechain destination `{master}` is the master bus; sidechain key input must target a track or aux return, not master"
    )]
    SidechainDestinationIsMaster {
        /// 被当作侧链目的的主总线身份。
        master: EntityId,
    },

    /// 同一目的组已有侧链键边（T-FIX-2017251，裁决 4581 B3）：求值口径是
    /// 每目的组首边胜出，第二条边只会静默不求值，必须响亮拒绝。
    /// 目的组：节点级边以目的节点为组，lane 边以目的轨 lane_chains 中
    /// 含 `dest_lane` 的组为组（无组命中时以该 lane 键本身为组）。
    #[error(
        "sidechain destination `{destination}` already has a key edge `{existing_edge}` for this destination group (dest lane {dest_lane:?}); only one sidechain key per destination group is evaluated, disconnect the existing edge first"
    )]
    SidechainDestinationAlreadyKeyed {
        /// 冲突的目的节点身份。
        destination: EntityId,
        /// 已存在的侧链边身份。
        existing_edge: EntityId,
        /// 新边的目的 lane 键（节点级边为 `None`）。
        dest_lane: Option<u8>,
    },

    /// 发送源是总线（辅助返回 / 主总线）：**只有 MIDI/音频轨能建发送**。
    #[error("send source `{bus}` is a bus; only audio/MIDI tracks may send to an aux return")]
    SendSourceIsBus {
        /// 被当作发送源的总线身份。
        bus: EntityId,
    },

    /// 路由边端点种类违反端点种类矩阵（T-FIX-2019767，审计 R1747-2）：
    /// SendToAux 只能 Midi|Audio → AuxReturn，BusToMaster 只能
    /// AuxReturn → Master，TrackToBus 只能 Midi|Audio → AuxReturn|Master。
    /// 模型/加载/MCP 均响亮拒绝，不静默丢边或近似。
    #[error(
        "routing edge `{edge}` ({kind:?}) from `{source_node}` ({source_kind:?}) to `{destination_node}` ({destination_kind:?}) violates the routing endpoint-kind matrix"
    )]
    RoutingEdgeKindMismatch {
        /// 出问题那条边的身份。
        edge: EntityId,
        /// 边的路由类型。
        kind: RoutingKind,
        /// 源节点身份。
        source_node: EntityId,
        /// 源轨类型。
        source_kind: TrackKind,
        /// 目的节点身份。
        destination_node: EntityId,
        /// 目的轨类型。
        destination_kind: TrackKind,
    },

    /// 路由边端点不是工程里的真实轨（幻影端点）：写面与加载均响亮拒绝，
    /// 避免幻影目的边吞掉「无出边默认直连主总线」而让源轨整轨无声。
    #[error(
        "routing edge `{edge}` references phantom endpoint `{node}` which is not a track in the project; add the real track before connecting routing edges"
    )]
    RoutingEdgePhantomEndpoint {
        /// 出问题那条边的身份。
        edge: EntityId,
        /// 不在工程音轨表里的端点身份。
        node: EntityId,
    },

    /// 同一 `(source, destination, kind, source_lane, dest_lane)` 已有
    /// 一条路由边（T-FIX-2019767，审计 R1747-2 G2）：重复边会让增益
    /// 静默叠加，模型/加载响亮拒绝（Sidechain 不同 lane 是合法边，
    /// 键含 lane 不误拒）。
    #[error(
        "routing edge `{edge}` duplicates existing edge `{existing_edge}` (same source, destination, kind and lanes); duplicate routing edges would silently stack gain"
    )]
    RoutingEdgeDuplicate {
        /// 重复的那条边身份。
        edge: EntityId,
        /// 已存在的同键边身份。
        existing_edge: EntityId,
    },

    /// 同一集合中出现了重复身份。
    #[error("duplicate entity id `{id}`")]
    DuplicateEntityId {
        /// 冲突的身份。
        id: EntityId,
    },

    /// 引用了不存在的音轨。
    #[error("track `{id}` not found")]
    TrackNotFound {
        /// 缺失的音轨身份。
        id: EntityId,
    },

    /// 引用了不存在的片段池条目。
    #[error("clip `{id}` not found in clip pool")]
    ClipNotFound {
        /// 缺失的片段身份。
        id: EntityId,
    },

    /// 引用了不存在的音符。
    #[error("note `{id}` not found")]
    NoteNotFound {
        /// 缺失的音符身份。
        id: EntityId,
    },

    /// 引用了不存在的片段摆放 (placement)。
    #[error("clip placement `{id}` not found")]
    ClipPlacementNotFound {
        /// 缺失的摆放身份。
        id: EntityId,
    },

    /// take 组指向的摆放不存在（键 = 摆放身份，但全工程找不到承载它的摆放）。
    #[error("take group `{placement}` has no owning clip placement")]
    TakeGroupOrphan {
        /// 找不到承载摆放的组身份（= 摆放身份）。
        placement: EntityId,
    },

    /// take 组没有任何候选 take。
    #[error("take group `{placement}` has no takes")]
    TakeGroupEmpty {
        /// 空组的身份（= 摆放身份）。
        placement: EntityId,
    },

    /// take 组里同一个片段出现了两次。
    #[error("take group `{placement}` lists clip `{clip_id}` twice")]
    TakeGroupDuplicateTake {
        /// 组身份（= 摆放身份）。
        placement: EntityId,
        /// 重复的片段身份。
        clip_id: EntityId,
    },

    /// take 组里的候选不是音频片段（take 只对音频有意义）。
    #[error("take group `{placement}` take clip `{clip_id}` is not an audio clip")]
    TakeGroupTakeNotAudio {
        /// 组身份（= 摆放身份）。
        placement: EntityId,
        /// 非音频的候选片段身份。
        clip_id: EntityId,
    },

    /// 摆放的 clip_id 与激活 take 不一致（切换激活 take 必须同步两侧）。
    #[error("placement `{placement}` clip `{placement_clip}` is not the active take `{take_clip}`")]
    TakeGroupActiveMismatch {
        /// 摆放身份。
        placement: EntityId,
        /// 摆放自己记录的片段身份。
        placement_clip: EntityId,
        /// take 组记录的激活片段身份。
        take_clip: EntityId,
    },

    /// 带 take 组的摆放开启了循环（comp 切段与循环展开语义冲突）。
    #[error("placement `{placement}` has both a take group and looping enabled")]
    TakeGroupOnLoopingPlacement {
        /// 摆放身份。
        placement: EntityId,
    },

    /// take 下标越界。
    #[error("take index {take} out of range 0..{count} for placement `{placement}`")]
    TakeIndexOutOfRange {
        /// 摆放身份。
        placement: EntityId,
        /// 越界的下标。
        take: u32,
        /// 候选 take 条数。
        count: usize,
    },

    /// comp 区间越出摆放时值或首尾倒置。
    #[error(
        "comp region {start_tick}..{end_tick} outside placement `{placement}` (duration {duration_ticks})"
    )]
    CompRegionOutOfRange {
        /// 摆放身份。
        placement: EntityId,
        /// 区间起点（相对摆放起点）。
        start_tick: u64,
        /// 区间终点（相对摆放起点）。
        end_tick: u64,
        /// 摆放时值。
        duration_ticks: u64,
    },

    /// 摆放仍挂着 take 组，不能直接删除（先 SetClipTakes(None) 拆组）。
    #[error(
        "placement `{placement}` still owns a take group; clear it with SetClipTakes before removing"
    )]
    TakeGroupBlocksRemoval {
        /// 仍带组的摆放身份。
        placement: EntityId,
    },

    /// comp 区间互相重叠或未按升序排列。
    #[error(
        "comp region starting at {start_tick} overlaps the previous one in placement `{placement}`"
    )]
    CompRegionOverlap {
        /// 摆放身份。
        placement: EntityId,
        /// 与上一段重叠的区间起点（相对摆放起点）。
        start_tick: u64,
    },

    /// 引用了不存在的路由边。
    #[error("routing edge `{id}` not found")]
    RoutingEdgeNotFound {
        /// 缺失的路由边身份。
        id: EntityId,
    },

    /// 片段仍被摆放引用，不能从片段池移除 [ARCH-OPS-001]。
    #[error("clip `{clip_id}` is still referenced by {placement_count} placement(s)")]
    ClipInUse {
        /// 片段身份。
        clip_id: EntityId,
        /// 仍引用它的摆放数量。
        placement_count: usize,
    },
    /// 路由节点仍被路由边引用，不能移除 [ARCH-OPS-001]。
    #[error("routing node `{node}` is still referenced by {edge_count} edge(s)")]
    RoutingNodeInUse {
        /// 节点身份。
        node: EntityId,
        /// 仍引用它的边数量。
        edge_count: usize,
    },
    /// 引用了不存在的路由节点。
    #[error("routing node `{id}` not found in routing graph")]
    RoutingNodeNotFound {
        /// 缺失的路由节点身份。
        id: EntityId,
    },

    /// 路由音频子图成环。`path` 是闭合路径（首尾为同一节点）。
    #[error("routing cycle detected: {}", format_cycle_path(path))]
    RoutingCycle {
        /// 闭合环路径（首尾为同一节点）。
        path: Vec<EntityId>,
    },

    /// `folder_id` 父子关系成环。`path` 是闭合路径（首尾为同一节点）。
    #[error("folder cycle detected: {}", format_cycle_path(path))]
    FolderCycle {
        /// 闭合环路径（首尾为同一节点）。
        path: Vec<EntityId>,
    },

    /// 文件夹父级种类不允许：只有 MIDI/音频轨可当父级；主总线与辅助返回
    /// 不是可见行/不是编组容器，挂上去会导致隐藏陷阱或结构错位（T-FIX-2020131 F3）。
    #[error(
        "folder parent `{parent}` has kind {kind:?}; only Midi/Audio tracks may be a folder parent"
    )]
    FolderParentKindInvalid {
        /// 被当作父级的轨道身份。
        parent: EntityId,
        /// 父级的轨道种类。
        kind: TrackKind,
    },

    /// 设备插槽下标越界。
    #[error("device slot index {index} out of range (device chain len {len})")]
    DeviceSlotOutOfRange {
        /// 请求的插槽下标。
        index: usize,
        /// 当前设备链长度。
        len: usize,
    },

    /// 插件绑定挂在了非外部设备上（ADR-0069 D4：只有 `ExternalInstrument` /
    #[error("plugin binding on non-external device kind {kind:?}")]
    PluginBindingKindMismatch {
        /// 实际的设备类型。
        kind: crate::project::DeviceKind,
    },

    /// 参数下标越界。
    #[error("parameter index {index} out of range (len {len})")]
    ParamIndexOutOfRange {
        /// 请求的参数下标。
        index: usize,
        /// 该设备的参数个数。
        len: usize,
    },

    /// 宏下标越界。
    #[error("macro index {index} out of range (len {len})")]
    MacroIndexOutOfRange {
        /// 请求的宏下标。
        index: usize,
        /// 该音轨的宏个数。
        len: usize,
    },

    /// 引用了不存在的自动化点。
    #[error("automation point `{id}` not found")]
    AutomationPointNotFound {
        /// 缺失的自动化点身份。
        id: EntityId,
    },

    /// 引用了不存在的曲式段落。
    #[error("section `{id}` not found")]
    SectionNotFound {
        /// 缺失的段落身份。
        id: EntityId,
    },

    /// Session 场景的插槽指向了**别的轨**上的摆放。
    #[error(
        "scene `{scene}` slot for track `{track}` points at placement `{placement}` owned by another track"
    )]
    SceneSlotTrackMismatch {
        /// 出问题的场景身份。
        scene: EntityId,
        /// 插槽所在的音轨身份。
        track: EntityId,
        /// 实际指向的摆放身份（它住在另一条轨上）。
        placement: EntityId,
    },

    /// 引用了不存在的场景。
    #[error("scene `{id}` not found")]
    SceneNotFound {
        /// 缺失的场景身份。
        id: EntityId,
    },

    /// 引用了不存在的提交。
    #[error("commit `{id}` not found in commit graph")]
    CommitNotFound {
        /// 缺失的提交身份。
        id: EntityId,
    },

    /// 引用了不存在的分支。
    #[error("branch `{name}` not found")]
    BranchNotFound {
        /// 缺失的分支名。
        name: String,
    },

    /// 集合键与实体内部身份不一致。
    #[error("collection key `{key}` does not match embedded entity id `{embedded}`")]
    EntityKeyMismatch {
        /// 集合键。
        key: EntityId,
        /// 实体内部携带的身份。
        embedded: EntityId,
    },

    /// 资产集合的键与 `AssetMetadata.hash` 不一致。
    #[error("asset key `{key}` does not match embedded hash `{embedded}`")]
    AssetKeyMismatch {
        /// 集合键（内容哈希）。
        key: AssetHash,
        /// 元数据内部携带的哈希。
        embedded: AssetHash,
    },

    /// 自动化泳道的目标与它在文档里的**位置**不一致。两种情形共用本变体：
    #[error("automation lane target does not match its position: {key} vs {embedded}")]
    AutomationLaneTargetMismatch {
        /// 情形 1：集合键（目标调试形式）；情形 2：宿主音轨身份（规范 ULID 文本）。
        key: String,
        /// 情形 1：泳道内部携带的目标调试形式；情形 2：目标音轨身份（规范 ULID 文本）。
        embedded: String,
    },

    /// `master_bus_track_id` 指向的音轨不是 `Master` 类型。
    #[error("master bus track `{id}` must have kind `Master`")]
    MasterBusKindMismatch {
        /// 被引用的音轨身份。
        id: EntityId,
    },

    /// 主总线轨被标成了冻结态。
    #[error("master bus cannot be frozen: track `{id}` is the output, not a freezable source")]
    MasterBusFrozen {
        /// 被标成冻结态的主总线身份。
        id: EntityId,
    },

    /// 该操作要求 MIDI 片段，但目标是音频片段（或反之）。
    #[error("clip `{id}` does not hold the content kind required by this operation")]
    ClipContentKindMismatch {
        /// 片段身份。
        id: EntityId,
    },

    /// 片段合并的聚合不变量不成立（非相邻、重叠、时长和不等、音符多重集不等、
    #[error("clip merge rejected: {detail}")]
    MergePlacementsInvalid {
        /// 人话原因（稳定短语，便于日志与测试定位）。
        detail: &'static str,
    },

    /// 宏位置越界 (允许 0.0..=1.0)。
    #[error("macro value {value} out of range 0.0..=1.0")]
    MacroValueOutOfRange {
        /// 实际收到的宏位置。
        value: f32,
    },

    /// 宏到参数的映射深度越界 (允许 0.0..=1.0)。
    #[error("macro mapping depth {value} out of range 0.0..=1.0")]
    MacroDepthOutOfRange {
        /// 实际收到的映射深度。
        value: f32,
    },

    /// 工程已有主总线，却又要新建第二条 `TrackKind::Master` 轨（T-FIX-2016758，裁决 3954 F-04）。
    #[error(
        "only one master bus is allowed; this project already has master bus track {existing} — \
         do not pass trackKind=Master to addTrack"
    )]
    MasterBusAlreadyPresent {
        /// 工程里已有的那条主总线。
        existing: EntityId,
    },

    /// 操作载荷与文档当前状态不一致。
    #[error("`{op}` does not match the document state (payload / post-condition mismatch)")]
    OpStateMismatch {
        /// `Op` 的 JSON 变体名，便于日志定位。
        op: &'static str,
    },

    /// 目标音轨已冻结：改动其声音内容的操作被拒绝（T-FIX-2005088，冻结 S2）。
    #[error("track {track_id} is frozen: `{op}` is not allowed ({detail})")]
    FrozenTrack {
        /// 被冻结的音轨身份。
        track_id: EntityId,
        /// 被拒绝的 `Op` 变体名。
        op: &'static str,
        /// 人话原因（稳定短语，便于日志与测试定位）。
        detail: &'static str,
    },

    /// 该自动化目标不能被当前操作寻址。
    #[error("automation target cannot be addressed by this operation: {detail}")]
    AutomationTargetNotApplicable {
        /// 人话解释（例如"发送增益必须走 SetRoutingGain 以保留 Option 语义"）。
        detail: &'static str,
    },

    /// 循环展开在消费面请求物化的副本数超过安全上限。
    #[error(
        "循环展开要生成 {copies} 个音符副本，超过上限 {limit}：请缩短这条片段的循环长度、\
         或先关掉部分循环再导出（工程本身没有被改动）"
    )]
    LoopExpansionTooLarge {
        /// 本次消费面本应物化的有效副本数（含已物化与被省略部分）。
        copies: u64,
        /// 消费面选定的上限（[`crate::loop_plan::MAX_MATERIALIZED_NOTE_COPIES`]）。
        limit: usize,
    },

    /// 谱面投影总事件数超过物化上限（可能是 placement tiling，也可能是循环展开）。
    #[error("谱面投影要生成 {copies} 个音符事件，超过上限 {limit}：{advice}（工程本身没有被改动）")]
    NoteProjectionTooLarge {
        /// 本应物化的全部音符事件数。
        copies: u64,
        /// 允许物化的上限。
        limit: usize,
        /// 是否有实际生效的循环展开（决定文案是否提到循环）。
        loop_enabled: bool,
        /// 是否由共享片段的多摆放铺排（placement tiling）导致。
        placement_tiling: bool,
        /// 可执行建议（真实成因口径）。
        advice: String,
    },

    /// 设备延迟采样数越界（防止 PDC 分配数十 GB 导致 OOM，Batch 17 #2）。
    #[error("device latency {value} samples exceeds maximum {max}")]
    DeviceLatencyOutOfRange {
        /// 实际收到的延迟采样数。
        value: u32,
        /// 允许的最大值（[`crate::project::MAX_DEVICE_LATENCY_SAMPLES`]）。
        max: u32,
    },

    /// 时间轴 tick 越界（防止 1e12 极值毒化导出与渲染，Batch 17 #2）。
    #[error("{field} tick {value} exceeds maximum {max}")]
    TimelineTickOutOfRange {
        /// 出错的字段名。
        field: &'static str,
        /// 实际收到的 tick。
        value: u64,
        /// 允许的最大值（[`crate::project::MAX_TIMELINE_TICK`]）。
        max: u64,
    },

    /// 音符歌词或音素文本超出长度上限（Batch 17 #2/#30）。
    #[error("{field} length {len} exceeds maximum {max}")]
    NoteTextTooLong {
        /// 出错的字段名。
        field: &'static str,
        /// 实际长度。
        len: usize,
        /// 允许的最大长度。
        max: usize,
    },

    /// 显示名称为空、纯空白或含控制/零宽字符。
    #[error("{field} must not be empty, whitespace-only, or contain control/zero-width characters")]
    InvalidDisplayName {
        /// 出错的字段名。
        field: &'static str,
    },
}

impl ModelError {
    #[inline]
    pub(crate) const fn master_bus_already_present(existing: EntityId) -> Self {
        Self::MasterBusAlreadyPresent { existing }
    }

    #[inline]
    pub(crate) const fn op_state_mismatch(op: &'static str) -> Self {
        Self::OpStateMismatch { op }
    }

    #[inline]
    pub(crate) const fn non_finite(field: &'static str, value: f64) -> Self {
        Self::NonFiniteValue { field, value }
    }

    #[inline]
    pub(crate) const fn duplicate_entity_id(id: EntityId) -> Self {
        Self::DuplicateEntityId { id }
    }

    #[inline]
    pub(crate) const fn clip_not_found(id: EntityId) -> Self {
        Self::ClipNotFound { id }
    }

    #[inline]
    pub(crate) const fn track_not_found(id: EntityId) -> Self {
        Self::TrackNotFound { id }
    }

    #[inline]
    pub(crate) const fn routing_node_not_found(id: EntityId) -> Self {
        Self::RoutingNodeNotFound { id }
    }

    #[inline]
    pub(crate) const fn clip_placement_not_found(id: EntityId) -> Self {
        Self::ClipPlacementNotFound { id }
    }

    #[inline]
    pub(crate) const fn note_not_found(id: EntityId) -> Self {
        Self::NoteNotFound { id }
    }

    #[inline]
    pub(crate) const fn merge_placements_invalid(detail: &'static str) -> Self {
        Self::MergePlacementsInvalid { detail }
    }

    #[inline]
    pub(crate) const fn entity_key_mismatch(key: EntityId, embedded: EntityId) -> Self {
        Self::EntityKeyMismatch { key, embedded }
    }

    #[inline]
    pub(crate) const fn device_slot_out_of_range(index: usize, len: usize) -> Self {
        Self::DeviceSlotOutOfRange { index, len }
    }

    #[inline]
    pub(crate) const fn bpm_out_of_range(value: f64) -> Self {
        Self::BpmOutOfRange { value }
    }

    #[inline]
    pub(crate) const fn probability_out_of_range(value: f32) -> Self {
        Self::ProbabilityOutOfRange { value }
    }

    #[inline]
    pub(crate) const fn pitch_bend_out_of_range(value: i32, tick: u64) -> Self {
        Self::PitchBendCentsOutOfRange { value, tick }
    }

    #[inline]
    pub(crate) const fn clip_content_kind_mismatch(id: EntityId) -> Self {
        Self::ClipContentKindMismatch { id }
    }
}
