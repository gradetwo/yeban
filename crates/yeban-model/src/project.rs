//! 顶层工程文档 `YebanProjectV1` 与持久化 AST [MODEL-AST-002/003/004, MODEL-ISO-001]。

use std::collections::{BTreeMap, BTreeSet};

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::display_name::is_invisible_or_control;
use crate::error::ModelError;
use crate::ids::{AssetHash, EntityId};
use crate::music::{CurveType, MidiNote};

/// 本写入器产出的文档 schema 版本 [ADR-0001 D3]。
pub const PROJECT_SCHEMA_VERSION: u32 = 1;

/// 本文档格式要求的最低读取器版本。
pub const MIN_READER_VERSION: u32 = 1;

/// 本读取器自身实现的 schema 版本（版本门的比较基准）。
pub const READER_SCHEMA_VERSION: u32 = 1;

/// 本读取器接受的最低 `schema_version`（ISS-MX332R4W-B04D64）：
pub const MIN_SCHEMA_VERSION: u32 = 1;

/// 写入程序版本标记：workspace 语义版本 + **本次构建**的 build metadata。
pub const DEFAULT_WRITER_VERSION: &str = match option_env!("YEBAN_BUILD_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// 速度下界（含）。
pub const MIN_BPM: f64 = 20.0;

/// 速度上界（含）。
pub const MAX_BPM: f64 = 999.0;

/// 默认速度。
pub const DEFAULT_BPM: f64 = 120.0;

/// 默认确定性随机种子（ASCII `YEBAN` 前缀，便于在十六进制转储里一眼认出）。
pub const DEFAULT_RNG_SEED: u64 = 0x5945_4241_4E00_0001;

/// 设备声明处理延迟上限（采样点，Batch 17 #2：96 000 = 2 秒 @ 48 kHz；
/// 防止 `u32::MAX` 导致离线 PDC 分配 34 GB 崩溃）。
pub const MAX_DEVICE_LATENCY_SAMPLES: u32 = 96_000;

/// 时间轴 tick 上限（Batch 17 #2：1e8 tick ≈ 28 小时 @ 120 BPM / 960 PPQ；
/// 拦截 `1e12` 级摆放/速度点/拍号点/音符毒化导出与渲染）。
pub const MAX_TIMELINE_TICK: u64 = 100_000_000;

/// 单个音符歌词音节（`syllable`）最大 UTF-8 字节数（Batch 17 #2/#30）。
pub const MAX_NOTE_SYLLABLE_BYTES: usize = 256;

/// 单个音符最大音素（`phonemes`）条数（Batch 17 #2/#30）。
pub const MAX_NOTE_PHONEMES: usize = 64;

/// 单条音素字符串最大 UTF-8 字节数（Batch 17 #2/#30）。
pub const MAX_NOTE_PHONEME_BYTES: usize = 64;

/// 音频片段增益下界（dB，`ISS-MXWHPJMQ-AFC38B`）。
pub const CLIP_GAIN_MIN_DB: f32 = -96.0;

/// 音频片段增益上界（dB，`ISS-MXWHPJMQ-AFC38B`）。
pub const CLIP_GAIN_MAX_DB: f32 = 24.0;

/// 拍号 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeSignature {
    /// 分子 1..=32。
    pub numerator: u8,
    /// 分母 ∈ {1,2,4,8,16,32}。
    pub denominator: u8,
}

impl TimeSignature {
    /// 校验拍号取值范围。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !(1..=32).contains(&self.numerator) {
            return Err(ModelError::TimeSignatureNumeratorOutOfRange {
                value: self.numerator,
            });
        }
        if !matches!(self.denominator, 1 | 2 | 4 | 8 | 16 | 32) {
            return Err(ModelError::TimeSignatureDenominatorUnsupported {
                value: self.denominator,
            });
        }
        Ok(())
    }
}

impl Default for TimeSignature {
    /// 4/4 拍。
    fn default() -> Self {
        Self {
            numerator: 4,
            denominator: 4,
        }
    }
}

/// 调号 [MODEL-AST-002]（遵循 MIDI 标准：升降号数 + 调式）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeySignature {
    /// 升降号数量（-7 到 +7：负数表示降号数量，正数表示升号数量，0 为 C 大调 / A 小调）。
    pub sharps_flats: i8,
    /// 是否为小调（false = 大调 Major, true = 小调 Minor）。
    pub is_minor: bool,
}

impl KeySignature {
    /// 校验调号取值范围。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !(-7..=7).contains(&self.sharps_flats) {
            return Err(ModelError::KeySignatureSharpsFlatsOutOfRange {
                value: self.sharps_flats,
            });
        }
        Ok(())
    }
}

impl Default for KeySignature {
    /// 默认 C 大调（0 个升降号，大调）。
    fn default() -> Self {
        Self {
            sharps_flats: 0,
            is_minor: false,
        }
    }
}

/// 位深 [MODEL-AST-002]（规范枚举，序列化为精确字符串）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BitDepth {
    /// 16-bit 整数。
    Int16,
    /// 24-bit 整数。
    Int24,
    /// 32-bit 浮点。
    #[default]
    Float32,
}

/// 声相衰减律 [MODEL-AST-002]（规范枚举，序列化为精确字符串）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanLaw {
    /// 线性。
    Linear,
    /// 等功率 -3 dB。
    #[default]
    ConstantPowerMinus3dB,
    /// 等功率 -4.5 dB。
    ConstantPowerMinus4_5dB,
    /// 等功率 -6 dB。
    ConstantPowerMinus6dB,
}

/// CD 采样率（Hz）：规范枚举的最低档，单点登记在此（采样率规范属主），
/// 同 crate 内引用它，不散写字面量。
pub const CD_SAMPLE_RATE_HZ: u32 = 44_100;

/// 采样率 [MODEL-AST-002]（规范枚举 `{44100,48000,88200,96000,192000}`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SampleRate {
    /// 44.1 kHz。
    Hz44100,
    /// 48 kHz。
    Hz48000,
    /// 88.2 kHz。
    Hz88200,
    /// 96 kHz。
    Hz96000,
    /// 192 kHz。
    Hz192000,
}

impl SampleRate {
    /// 全部合法取值（升序）。
    pub const ALL: [Self; 5] = [
        Self::Hz44100,
        Self::Hz48000,
        Self::Hz88200,
        Self::Hz96000,
        Self::Hz192000,
    ];

    /// 转换为 Hz。
    #[must_use]
    pub const fn hz(self) -> u32 {
        match self {
            Self::Hz44100 => CD_SAMPLE_RATE_HZ,
            Self::Hz48000 => 48_000,
            Self::Hz88200 => 88_200,
            Self::Hz96000 => 96_000,
            Self::Hz192000 => 192_000,
        }
    }

    /// 从 Hz 解析，拒绝规范枚举之外的取值。
    pub fn from_hz(value: u32) -> Result<Self, ModelError> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.hz() == value)
            .ok_or(ModelError::SampleRateUnsupported { value })
    }
}

impl Default for SampleRate {
    /// 48 kHz（内部处理基准）。
    fn default() -> Self {
        Self::Hz48000
    }
}

impl Serialize for SampleRate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.hz())
    }
}

impl<'de> Deserialize<'de> for SampleRate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u32::deserialize(deserializer)?;
        Self::from_hz(raw).map_err(serde::de::Error::custom)
    }
}

/// 缓冲区长度 (frames) [MODEL-AST-002]（规范枚举 `{64,128,256,512,1024}`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BlockSize {
    /// 64 frames。
    Frames64,
    /// 128 frames。
    Frames128,
    /// 256 frames。
    Frames256,
    /// 512 frames。
    Frames512,
    /// 1024 frames。
    Frames1024,
}

impl BlockSize {
    /// 全部合法取值（升序）。
    pub const ALL: [Self; 5] = [
        Self::Frames64,
        Self::Frames128,
        Self::Frames256,
        Self::Frames512,
        Self::Frames1024,
    ];

    /// 转换为 frames。
    #[must_use]
    pub const fn frames(self) -> u32 {
        match self {
            Self::Frames64 => 64,
            Self::Frames128 => 128,
            Self::Frames256 => 256,
            Self::Frames512 => 512,
            Self::Frames1024 => 1024,
        }
    }

    /// 从 frames 解析，拒绝规范枚举之外的取值。
    pub fn from_frames(value: u32) -> Result<Self, ModelError> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.frames() == value)
            .ok_or(ModelError::BlockSizeUnsupported { value })
    }
}

impl Default for BlockSize {
    /// 256 frames（低时延与稳定性的折中）。
    fn default() -> Self {
        Self::Frames256
    }
}

impl Serialize for BlockSize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.frames())
    }
}

impl<'de> Deserialize<'de> for BlockSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u32::deserialize(deserializer)?;
        Self::from_frames(raw).map_err(serde::de::Error::custom)
    }
}

/// 音频硬件配置 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectAudioConfig {
    /// 采样率。
    pub sample_rate: SampleRate,
    /// 处理缓冲区长度。
    pub block_size: BlockSize,
    /// 位深。
    pub bit_depth: BitDepth,
    /// 声相衰减律。
    pub pan_law: PanLaw,
}

/// 工程元数据 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectMetadata {
    /// 作品描述。
    #[serde(default)]
    pub description: String,
    /// 创建时间 (Unix 毫秒)。
    pub created_at_unix_ms: u64,
    /// 最后修改时间 (Unix 毫秒)。
    pub modified_at_unix_ms: u64,
    /// 自由标签。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 同 schema 的未知元数据键（来自未升 schema 的更新写入器 / 手改文件）：
    /// 与顶层 `unknown_fields` 同口径 flatten 保留并原样回写，绝不静默丢弃
    /// （T-FIX-2019933 O1；兼容面要求保留，故不 `deny_unknown_fields`）。
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub unknown_fields: BTreeMap<String, serde_json::Value>,
}

/// 场景启动量化 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LaunchQuantization {
    /// 不量化（立即）。
    Off,
    /// 一小节。
    #[default]
    Bar,
    /// 两小节。
    TwoBars,
    /// 四小节。
    FourBars,
    /// 八小节。
    EightBars,
    /// 半拍（`1/2 Beat`）：四分音符拍的一半。
    HalfBeat,
    /// 四分之一拍（`1/4 Beat`）。
    QuarterBeat,
    /// 八分之一拍（`1/8 Beat`）。
    EighthBeat,
    /// 十六分之一拍（`1/16 Beat`）。
    SixteenthBeat,
}

/// 节拍器音量缺省（百分比）：旧工程没有该键时按满音量读取。
pub const METRONOME_VOLUME_DEFAULT: u8 = 100;
/// 节拍器音量上限（百分比）。
pub const METRONOME_VOLUME_MAX: u8 = 100;

/// 预备小节数上限（小节）：界面 `next_count_in_bars` 只循环 `0 → 1 → 2 → 0`，
/// 读写必须同域，越界一律拒绝（不静默夹取）。
pub const MAX_COUNT_IN_BARS: u8 = 2;

fn default_metronome_volume() -> u8 {
    METRONOME_VOLUME_DEFAULT
}

/// 通用播放标记点：时间轴上的命名位置，随工程持久化。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PlaybackMarker {
    /// 稳定身份（26 字符 Crockford Base32 ULID）。
    pub id: EntityId,
    /// 位置（tick）。
    pub tick: u64,
    /// 用户可见名称（可空）。
    #[serde(default)]
    pub label: String,
}

/// Chord annotation marker persisted on the project timeline.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChordMarker {
    /// Stable ULID identity.
    pub id: EntityId,
    /// Start position in 960-PPQ ticks.
    pub tick: u64,
    /// Span duration in 960-PPQ ticks.
    pub duration_ticks: u64,
    /// Chord symbol text (e.g. `"Cmaj7"`, `"Am"`).
    pub symbol: String,
}

/// Oscillator waveform for LFO modulation sources.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModWaveform {
    /// Sine wave.
    Sine,
    /// Triangle wave.
    Triangle,
    /// Sawtooth wave.
    Saw,
    /// Square wave.
    Square,
}

/// Modulation source for general parameter modulation routing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum ModSource {
    /// Periodic low-frequency oscillator (`rate_hz > 0`, `phase` in cycles).
    Lfo {
        /// Waveform shape.
        waveform: ModWaveform,
        /// Frequency in Hz.
        rate_hz: f32,
        /// Phase offset in cycles (`0.0..1.0`).
        phase: f32,
    },
    /// Deterministic stepped random sample-and-hold generator.
    RandomSnh {
        /// Update rate in Hz.
        rate_hz: f32,
        /// Deterministic hash seed.
        seed: u64,
    },
    /// Audio envelope follower driven by a source track.
    EnvFollower {
        /// Track whose audio energy feeds the follower.
        source_track_id: EntityId,
        /// Attack time in milliseconds.
        attack_ms: f32,
        /// Release time in milliseconds.
        release_ms: f32,
    },
}

fn default_mod_enabled() -> bool {
    true
}

/// General modulation route connecting a [`ModSource`] to an [`AutomationTarget`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ModRoute {
    /// Stable ULID identity.
    pub id: EntityId,
    /// Modulation signal generator.
    pub source: ModSource,
    /// Destination parameter target.
    pub target: AutomationTarget,
    /// Modulation depth in target units (finite).
    pub depth: f32,
    /// Whether this route is active.
    #[serde(default = "default_mod_enabled")]
    pub enabled: bool,
}

/// 走带/录音配置 [ARCH-TR-001]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportConfig {
    /// 节拍器是否默认开启。
    pub metronome_enabled: bool,
    /// 节拍器音量（0..=100，百分比）。缺省 100 ⇒ 旧工程逐字节行为不变。
    #[serde(default = "default_metronome_volume")]
    pub metronome_volume: u8,
    /// 录音前的预备小节数。
    pub count_in_bars: u8,
    /// 场景启动的默认量化。
    pub launch_quantization: LaunchQuantization,
    /// ⭐ Punch-in 打点（tick）。`None` = 未设区间 ⇒ 录音走整段旧口径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub punch_in_tick: Option<u64>,
    /// ⭐ Punch-out 打点（tick）。`None` = 未设区间。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub punch_out_tick: Option<u64>,
    /// ⭐ 播放循环（cycle）区间起点（tick）。`None` = 未设区间。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_start_tick: Option<u64>,
    /// ⭐ 播放循环（cycle）区间终点（tick）。`None` = 未设区间。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_end_tick: Option<u64>,
    /// ⭐ 播放循环开关是否开启（T-FIX-2020705）。此前只有区间落盘、开关不落盘，
    /// 重开只能强制关，而 Loop 导出仍用隐藏区间。缺省 `false` 且关时不序列化：
    /// 旧工程逐字节不变、重开保持关（不复活 ISS-MXX2M0RK 凭区间推断开启）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cycle_enabled: bool,
    /// ⭐ 保存的播放头位置（tick）。`None` = 未保存过 ⇒ 打开时恢复到 0。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead_ticks: Option<u64>,
}

impl TransportConfig {
    /// 结构校验：预备小节数必须在 `0..=MAX_COUNT_IN_BARS` 内。
    ///
    /// `record_wav` 照 `count_in_bars` 数预备拍，越界值会让一次录音静默多等几十小节，
    /// 因此在**所有**入口（MCP 载荷 / op 校验 / 工程加载）用同一条判据拒收。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.count_in_bars > MAX_COUNT_IN_BARS {
            return Err(ModelError::CountInBarsOutOfRange {
                value: self.count_in_bars,
            });
        }
        Ok(())
    }
}

/// 手工 `Default`：`metronome_volume` 必须取文档缺省 100，而不是 `u8` 的
impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            metronome_enabled: false,
            metronome_volume: METRONOME_VOLUME_DEFAULT,
            count_in_bars: 0,
            launch_quantization: LaunchQuantization::default(),
            punch_in_tick: None,
            punch_out_tick: None,
            cycle_start_tick: None,
            cycle_end_tick: None,
            cycle_enabled: false,
            playhead_ticks: None,
        }
    }
}

/// 音轨类型 [MODEL-AST-002]（规范枚举）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackKind {
    /// MIDI / 乐器轨。
    #[default]
    Midi,
    /// 音频轨。
    Audio,
    /// 辅助返回轨 (Aux Return)。
    AuxReturn,
    /// 主总线。
    Master,
}

/// 设备类型 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceKind {
    /// 内置乐器。
    #[default]
    InternalInstrument,
    /// 内置效果器。
    InternalEffect,
    /// 外部乐器（插件宿主）。
    ExternalInstrument,
    /// 外部效果器（插件宿主）。
    ExternalEffect,
}

/// 单个参数值。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ParameterValue {
    /// 参数名。
    pub name: String,
    /// 当前值（必须有限）。
    pub value: f32,
    /// 物理单位（如 `dB` / `Hz` / `%`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Optional host-native parameter ID (VST3 `ParamID` / CLAP `clap_id`) so
    /// external plugin parameter tweaks map reliably in live and offline hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param_id: Option<u32>,
}

impl ParameterValue {
    /// 校验数值有限性（`NaN`/`±Inf` 无法确定性序列化，一律拒绝）。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !self.value.is_finite() {
            return Err(ModelError::non_finite(
                "device.param.value",
                f64::from(self.value),
            ));
        }
        Ok(())
    }
}

/// 插件绑定（ADR-0069 D4）：设备挂接的外部插件。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PluginBinding {
    /// 插件路径（包／动态库／`stub:` 桩）。
    pub path: String,
    /// 类指名（类名或 CID 十六进制；`None` = 取首个乐器类，由宿主在加载时解析）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// ⭐ **插件状态容器字节**（T-FIX-345）：`YBPGST01` 的完整编码（处理器 blob
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state: Vec<u8>,
}

/// 设备定义（设备链中的一格）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DeviceDefinition {
    /// 设备实例身份。
    pub id: EntityId,
    /// 显示名。
    pub name: String,
    /// 设备类型。
    pub kind: DeviceKind,
    /// 是否旁通。
    pub bypassed: bool,
    /// 参数列表。
    pub params: Vec<ParameterValue>,
    /// 本设备引入的处理延迟（采样点）[ARCH-PDC-001]。
    pub latency_samples: u32,
    /// 插件绑定（ADR-0069 D4；`None` = 无绑定，旧文档逐字可读）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginBinding>,
    /// 卷积混响设备引用的**真实 IR WAV 资产哈希**（P1 真实 IR）。
    ///
    /// `Some(hash)` 时，卷积设备从工程资产里读取该 WAV 并烘焙为 IR
    /// （`bake_impulse_response` + `convolution_of_baked`），覆盖参数化的合成 IR；
    /// `None`（缺省）时保持原有的 mix3 配方合成 IR，旧工程逐字兼容。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ir_asset: Option<String>,
}

impl Default for DeviceDefinition {
    fn default() -> Self {
        Self {
            id: EntityId::default(),
            name: "Device".to_owned(),
            kind: DeviceKind::default(),
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        }
    }
}

impl DeviceDefinition {
    /// 校验全部参数有限性、延迟上限与插件绑定的 kind 约束。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.latency_samples > MAX_DEVICE_LATENCY_SAMPLES {
            return Err(ModelError::DeviceLatencyOutOfRange {
                value: self.latency_samples,
                max: MAX_DEVICE_LATENCY_SAMPLES,
            });
        }
        for param in &self.params {
            param.validate()?;
        }
        if self.plugin.is_some()
            && !matches!(
                self.kind,
                DeviceKind::ExternalInstrument | DeviceKind::ExternalEffect
            )
        {
            return Err(ModelError::PluginBindingKindMismatch { kind: self.kind });
        }
        Ok(())
    }
}

/// 自动化目标的强类型寻址 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AutomationTarget {
    /// 音轨音量。
    TrackVolume {
        /// 目标音轨。
        track_id: EntityId,
    },
    /// 音轨声相。
    TrackPan {
        /// 目标音轨。
        track_id: EntityId,
    },
    /// 发送增益（路由边 = 发送通路的唯一标识）。
    SendGain {
        /// 所属音轨。
        track_id: EntityId,
        /// 发送所对应的路由边。
        edge_id: EntityId,
    },
    /// 设备参数。
    DeviceParam {
        /// 目标音轨。
        track_id: EntityId,
        /// 设备链下标。
        slot_index: usize,
        /// 参数下标。
        param_index: usize,
    },
    /// 宏控制。
    Macro {
        /// 目标音轨。
        track_id: EntityId,
        /// 宏下标。
        macro_index: usize,
    },
    /// ⭐ **MIDI CC**（`#341`）：驱动连续控制器的自动化泳道。
    MidiCc {
        /// 目标音轨。
        track_id: EntityId,
        /// 控制器号（`0..=127`）。
        controller: u8,
        /// MIDI 通道（`0..=15`）；`None` = 旧文档缺省，导出时沿用本轨通道。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<u8>,
    },
}

/// 宏到参数的映射。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct MacroMapping {
    /// 被映射的自动化目标。
    pub target: AutomationTarget,
    /// 映射振幅，**目标单位**（`#297` 裁决）。
    pub depth: f32,
}

impl MacroMapping {
    /// 校验映射深度。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !self.depth.is_finite() {
            return Err(ModelError::non_finite(
                "macro.mapping.depth",
                f64::from(self.depth),
            ));
        }
        Ok(())
    }
}

/// 宏参数。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct MacroParameter {
    /// 宏名。
    pub name: String,
    /// 宏当前位置 0.0..=1.0。
    pub value: f32,
    /// 映射列表。
    pub mappings: Vec<MacroMapping>,
}

impl MacroParameter {
    /// 校验宏位置与全部映射。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !self.value.is_finite() || !(0.0..=1.0).contains(&self.value) {
            return Err(ModelError::MacroValueOutOfRange { value: self.value });
        }
        for mapping in &self.mappings {
            mapping.validate()?;
        }
        Ok(())
    }
}

/// 自动化点 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct AutomationPoint {
    /// 自动化点身份。
    pub id: EntityId,
    /// 时间位置 (tick)。
    pub tick: u64,
    /// 参数值（必须有限）。
    pub value: f32,
    /// 到下一个点的曲线形状。
    pub curve: CurveType,
}

impl AutomationPoint {
    /// 校验数值有限性。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !self.value.is_finite() {
            return Err(ModelError::non_finite(
                "automation.point.value",
                f64::from(self.value),
            ));
        }
        Ok(())
    }
}

/// 自动化取值的**单位**（由 [`AutomationTarget`] 派生，不单独存储）。
#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub enum AutomationUnit {
    /// 分贝 (dB)。
    Decibels,
    /// 归一化 0.0..=1.0。
    Normalized,
    /// 双极 -1.0..=1.0。
    Bipolar,
    /// 目标自有单位（设备参数：模型不知道它的量纲，取域也不可知）。
    #[default]
    Native,
}

impl AutomationUnit {
    /// 界面轴标签用的符号；未知/无量纲返回空串。
    #[must_use]
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Decibels => "dB",
            Self::Normalized | Self::Bipolar | Self::Native => "",
        }
    }
}

/// 自动化**取值域**：闭区间 `[min, max]`（单位见泳道目标派生的 [`AutomationUnit`]）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutomationValueDomain {
    min: f32,
    max: f32,
}

impl AutomationValueDomain {
    /// 由两个端点构造：端点按定义**排序**为闭区间 `[min, max]`（这不是"修正输入"，
    pub fn new(first: f32, second: f32) -> Result<Self, ModelError> {
        if !first.is_finite() {
            return Err(ModelError::non_finite(
                "automation.lane.domain.min",
                f64::from(first),
            ));
        }
        if !second.is_finite() {
            return Err(ModelError::non_finite(
                "automation.lane.domain.max",
                f64::from(second),
            ));
        }
        Ok(Self {
            min: first.min(second),
            max: first.max(second),
        })
    }

    /// 取值域下界（恒 `<= max`）。
    #[must_use]
    pub const fn min(self) -> f32 {
        self.min
    }

    /// 取值域上界（恒 `>= min`）。
    #[must_use]
    pub const fn max(self) -> f32 {
        self.max
    }

    /// 区间宽度（恒 `>= 0`）。
    #[must_use]
    pub fn span(self) -> f32 {
        self.max - self.min
    }

    /// 常量端点的内部构造：调用者保证 `min <= max` 且两者有限。
    pub(crate) fn pinned(min: f32, max: f32) -> Self {
        debug_assert!(min.is_finite() && max.is_finite() && min <= max);
        Self { min, max }
    }
}

impl serde::Serialize for AutomationValueDomain {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("AutomationValueDomain", 2)?;
        state.serialize_field("min", &self.min)?;
        state.serialize_field("max", &self.max)?;
        state.end()
    }
}

impl<'de> serde::Deserialize<'de> for AutomationValueDomain {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Repr {
            min: f32,
            max: f32,
        }
        let repr = Repr::deserialize(deserializer)?;
        Self::new(repr.min, repr.max).map_err(serde::de::Error::custom)
    }
}

/// 自动化**写模式**（录制时如何把参数动作写进泳道）。
#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub enum AutomationWriteMode {
    /// 不录制。
    #[default]
    Off,
    /// 走带时只要参数被改动就写入（写到底）。
    Write,
    /// 仅在该参数正被手动触碰时写入（松手即停）。
    Touch,
    /// 一直写入，直到显式停止（松手不停）。
    Latch,
}

impl AutomationWriteMode {
    /// 是否为 `Off`（隐式泳道的判据之一：`Off` 的泳道不参与 `is_implicit` 的判定）。
    #[must_use]
    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }
}

/// 自动化泳道（一个目标一条）[MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AutomationLane {
    /// 该泳道控制的目标。
    pub target: AutomationTarget,
    /// 自动化点集合，键为点身份（`BTreeMap` 保证迭代顺序确定）[MODEL-AST-003]。
    pub points: BTreeMap<EntityId, AutomationPoint>,
    /// **读**开关：走带/离线渲染是否应用本泳道。`false` 表示泳道被关掉
    pub read_enabled: bool,
    /// **写**模式（录制）。
    pub write_mode: AutomationWriteMode,
    /// 该泳道的显式取值域覆盖；`None` 表示取目标的固有值域
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<AutomationValueDomain>,
    /// `DeviceParam` 泳道创建时绑定的设备身份（`None` = 旧工程未绑定）。
    /// 槽位设备被替换/删除后，读取侧据此响亮披露目标漂移，阻止新设备静默接管旧泳道。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_device_id: Option<EntityId>,
}

impl AutomationLane {
    /// 隐式泳道的规范形状：`SetAutomationPoint` 首次触碰某目标时创建的那一条。
    #[must_use]
    pub fn implicit(target: AutomationTarget) -> Self {
        Self {
            target,
            points: BTreeMap::new(),
            read_enabled: true,
            write_mode: AutomationWriteMode::Off,
            domain: None,
            bound_device_id: None,
        }
    }

    /// 是否与隐式泳道**逐位不可区分**（无点 + 全默认属性）。
    ///
    /// 显式创建的全默认泳道也是这个形状并会落盘；它与"没有泳道"的
    /// 等价性由 `Op` 前置条件的归一化视图处理，删点自动回收也以此
    /// 判据为准。
    #[must_use]
    pub fn is_implicit(&self) -> bool {
        self.points.is_empty()
            && self.read_enabled
            && self.write_mode.is_off()
            && self.domain.is_none()
    }

    /// 校验泳道自身：目标固有上界（MidiCc 控制器/通道）、采样点的键/身份一致、取值有限。
    pub fn validate(&self) -> Result<(), ModelError> {
        self.target.validate_intrinsic()?;
        for (point_id, point) in &self.points {
            if *point_id != point.id {
                return Err(ModelError::entity_key_mismatch(*point_id, point.id));
            }
            point.validate()?;
        }
        Ok(())
    }
}

/// `BTreeMap<AutomationTarget, AutomationLane>` 的 JSON 形态：按键升序的数组。
mod automation_lane_map {
    use std::collections::BTreeMap;

    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{AutomationLane, AutomationTarget};

    /// 按 `BTreeMap` 键序把泳道展开为数组。
    pub fn serialize<S: Serializer>(
        lanes: &BTreeMap<AutomationTarget, AutomationLane>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(lanes.len()))?;
        for lane in lanes.values() {
            sequence.serialize_element(lane)?;
        }
        sequence.end()
    }

    /// 把数组收拢回 `BTreeMap`；同一目标出现两次即拒绝。
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<AutomationTarget, AutomationLane>, D::Error> {
        let lanes = Vec::<AutomationLane>::deserialize(deserializer)?;
        let mut map: BTreeMap<AutomationTarget, AutomationLane> = BTreeMap::new();
        for lane in lanes {
            if map.insert(lane.target, lane).is_some() {
                return Err(serde::de::Error::custom(
                    "duplicate automation lane target in track.automation_lanes",
                ));
            }
        }
        Ok(map)
    }
}

/// 循环配置。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoopConfig {
    /// 是否启用循环。
    pub enabled: bool,
    /// 循环起点 (tick)。
    pub start_tick: u64,
    /// 循环终点 (tick)。
    pub end_tick: u64,
}

impl LoopConfig {
    /// 校验循环区间。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.enabled && self.end_tick <= self.start_tick {
            return Err(ModelError::ZeroDuration);
        }
        Ok(())
    }
}

/// 片段池条目 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ClipPoolEntry {
    /// 片段身份。
    pub id: EntityId,
    /// 显示名。
    pub name: String,
    /// 片段内容。
    pub content: ClipContent,
}

/// 片段内容。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum ClipContent {
    /// MIDI 片段：音符集合，键为音符身份（`BTreeMap`）[MODEL-AST-003, MODEL-AST-005]。
    Midi {
        /// 音符集合。
        notes: BTreeMap<EntityId, MidiNote>,
    },
    /// 音频片段：内容寻址的资产引用 + 增益。
    Audio {
        /// 资产哈希（CAS 键）[MODEL-AST-007]。
        asset: AssetHash,
        /// 片段增益 (dB)。
        gain_db: f32,
        /// 弹性拉伸比（输出秒 / 输入秒；`1.0` = 原速）。
        #[serde(
            default = "default_audio_stretch_ratio",
            skip_serializing_if = "is_identity_stretch_ratio"
        )]
        stretch_ratio: f32,
        /// 音高移动（音分；正值升高，`0.0` = 不移调），与拉伸比**独立**。
        #[serde(
            default = "default_audio_pitch_shift_cents",
            skip_serializing_if = "is_zero_pitch_shift_cents"
        )]
        pitch_shift_cents: f32,
        /// 音频反转（`true` = 整段素材倒放）。在 DSP 离线变换层应用，
        /// 与 `stretch_ratio` / `pitch_shift_cents` 叠加。默认 `false`。
        #[serde(default, skip_serializing_if = "is_false")]
        reverse: bool,
        /// 逐片段等功率声像（`-1.0` 全左、`0.0` 居中、`1.0` 全右）。默认居中。
        #[serde(default, skip_serializing_if = "is_zero_pan")]
        pan: f32,
        /// 逐片段混响送量（dB；`-60.0` 及以下 = 不送，越过片段进入轨道效果链）。
        /// 默认 `-60.0`（不送）。
        #[serde(
            default = "default_audio_send_db",
            skip_serializing_if = "is_muted_send"
        )]
        send_db: f32,
    },
}

/// `reverse` 的 serde 缺省：`false`（旧工程逐字节不变）。
fn is_false(value: &bool) -> bool {
    !*value
}

/// `pan` 的 serde 缺省：`0.0`（居中，旧工程逐字节不变）。
fn is_zero_pan(value: &f32) -> bool {
    *value == 0.0
}

/// `send_db` 的 serde 缺省：`-60.0`（不送）。
fn default_audio_send_db() -> f32 {
    -60.0
}

/// 不送混响时 `send_db` 不落盘（旧工程逐字节不变）。
fn is_muted_send(value: &f32) -> bool {
    *value <= -60.0
}

/// 音频片段的 DSP 弹性参数（[`ClipContent::Audio`] 的**只读投影**）。
///
/// 这三项在 DSP 离线变换层应用，并作为变换 PCM 的缓存键；
/// `pan` / `send_db` 属于混音层，另见 [`AudioClipMix`]。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioClipTransform {
    /// 弹性拉伸比（输出秒 / 输入秒；`1.0` = 原速）。
    pub stretch_ratio: f32,
    /// 音高移动（音分；`0.0` = 不移调）。
    pub pitch_shift_cents: f32,
    /// 音频反转（`true` = 整段素材倒放）。
    pub reverse: bool,
}

/// 音频片段的混音层参数（[`ClipContent::Audio`] 的**只读投影**）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioClipMix {
    /// 逐片段等功率声像（`-1.0`..=`1.0`）。
    pub pan: f32,
    /// 逐片段混响送量（dB；`<= -60.0` = 不送）。
    pub send_db: f32,
}

impl Default for AudioClipTransform {
    fn default() -> Self {
        Self {
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
            reverse: false,
        }
    }
}

impl Default for AudioClipMix {
    fn default() -> Self {
        Self {
            pan: 0.0,
            send_db: -60.0,
        }
    }
}

impl AudioClipTransform {
    /// 三项都是恒等值（原速、原调、不反转）。
    #[must_use]
    pub fn is_identity(self) -> bool {
        self.stretch_ratio == 1.0 && self.pitch_shift_cents == 0.0 && !self.reverse
    }

    /// 校验值域与有限性。
    pub fn validate(self) -> Result<(), ModelError> {
        if !self.stretch_ratio.is_finite() {
            return Err(ModelError::non_finite(
                "clip.audio.stretch_ratio",
                f64::from(self.stretch_ratio),
            ));
        }
        if !(crate::music::AUDIO_CLIP_STRETCH_MIN..=crate::music::AUDIO_CLIP_STRETCH_MAX)
            .contains(&self.stretch_ratio)
        {
            return Err(ModelError::AudioClipStretchOutOfRange {
                value: self.stretch_ratio,
            });
        }
        if !self.pitch_shift_cents.is_finite() {
            return Err(ModelError::non_finite(
                "clip.audio.pitch_shift_cents",
                f64::from(self.pitch_shift_cents),
            ));
        }
        if self.pitch_shift_cents.abs() > crate::music::AUDIO_CLIP_PITCH_MAX_ABS_CENTS {
            return Err(ModelError::AudioClipPitchOutOfRange {
                value: self.pitch_shift_cents,
            });
        }
        Ok(())
    }
}

/// `stretch_ratio` 的 serde 缺省：`1.0`（原速）。
fn default_audio_stretch_ratio() -> f32 {
    1.0
}

/// `pitch_shift_cents` 的 serde 缺省：`0.0`（原调）。
fn default_audio_pitch_shift_cents() -> f32 {
    0.0
}

/// 恒等拉伸比不落盘（旧工程逐字节不变）。
fn is_identity_stretch_ratio(value: &f32) -> bool {
    *value == 1.0
}

/// 零音高移动不落盘（旧工程逐字节不变）。
fn is_zero_pitch_shift_cents(value: &f32) -> bool {
    *value == 0.0
}

impl Default for ClipContent {
    fn default() -> Self {
        Self::Midi {
            notes: BTreeMap::new(),
        }
    }
}

impl ClipContent {
    /// 校验片段内容。
    pub fn validate(&self) -> Result<(), ModelError> {
        match self {
            Self::Midi { notes } => {
                for (key, note) in notes {
                    if *key != note.id {
                        return Err(ModelError::entity_key_mismatch(*key, note.id));
                    }
                    note.validate()?;
                }
                Ok(())
            }
            Self::Audio {
                gain_db,
                stretch_ratio,
                pitch_shift_cents,
                pan,
                send_db,
                ..
            } => {
                if !gain_db.is_finite() {
                    return Err(ModelError::non_finite(
                        "clip.audio.gain_db",
                        f64::from(*gain_db),
                    ));
                }
                if !(CLIP_GAIN_MIN_DB..=CLIP_GAIN_MAX_DB).contains(gain_db) {
                    return Err(ModelError::GainOutOfRange { value: *gain_db });
                }
                if !pan.is_finite() || pan.abs() > 1.0 {
                    return Err(ModelError::non_finite("clip.audio.pan", f64::from(*pan)));
                }
                if !send_db.is_finite() || *send_db > 24.0 {
                    return Err(ModelError::non_finite(
                        "clip.audio.send_db",
                        f64::from(*send_db),
                    ));
                }
                AudioClipTransform {
                    stretch_ratio: *stretch_ratio,
                    pitch_shift_cents: *pitch_shift_cents,
                    reverse: false,
                }
                .validate()
            }
        }
    }

    /// 只读访问 MIDI 音符集合；非 MIDI 片段返回 `None`。
    #[must_use]
    pub fn notes(&self) -> Option<&BTreeMap<EntityId, MidiNote>> {
        match self {
            Self::Midi { notes } => Some(notes),
            Self::Audio { .. } => None,
        }
    }

    /// 可变访问 MIDI 音符集合；非 MIDI 片段返回 `None`。
    #[must_use]
    pub fn notes_mut(&mut self) -> Option<&mut BTreeMap<EntityId, MidiNote>> {
        match self {
            Self::Midi { notes } => Some(notes),
            Self::Audio { .. } => None,
        }
    }

    /// 音频片段的 DSP 弹性参数（含反转）；MIDI 片段返回 `None`。
    #[must_use]
    pub fn audio_transform(&self) -> Option<AudioClipTransform> {
        match self {
            Self::Midi { .. } => None,
            Self::Audio {
                stretch_ratio,
                pitch_shift_cents,
                reverse,
                ..
            } => Some(AudioClipTransform {
                stretch_ratio: *stretch_ratio,
                pitch_shift_cents: *pitch_shift_cents,
                reverse: *reverse,
            }),
        }
    }

    /// 音频片段的混音层参数（声像 + 混响送量）；MIDI 片段返回 `None`。
    #[must_use]
    pub fn audio_mix(&self) -> Option<AudioClipMix> {
        match self {
            Self::Midi { .. } => None,
            Self::Audio { pan, send_db, .. } => Some(AudioClipMix {
                pan: *pan,
                send_db: *send_db,
            }),
        }
    }
}

/// 摆放级舞台 cue 身份（独立于共享 `ClipPoolEntry`；按摆放身份持久化）。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PlacementCue {
    /// cue 显示名。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// 舞台 cue 号（如 `Q12`）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub number: String,
    /// 舞台提示 / 备注。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// 是否待机（standby）提示。
    #[serde(default, skip_serializing_if = "is_false")]
    pub standby: bool,
}

impl PlacementCue {
    /// 相对 `previous` 发生变化的字段名（固定顺序），供覆盖披露与错误 detail 复用。
    #[must_use]
    pub fn changed_fields_from(&self, previous: &Self) -> Vec<&'static str> {
        let mut fields = Vec::new();
        if self.name != previous.name {
            fields.push("name");
        }
        if self.number != previous.number {
            fields.push("number");
        }
        if self.notes != previous.notes {
            fields.push("notes");
        }
        if self.standby != previous.standby {
            fields.push("standby");
        }
        fields
    }

    /// 编号唯一性键：trim 后 ASCII 大小写不敏感；空/纯空白（未编号 cue）返回
    /// `None`，不参与编号唯一性。原字段值不因此改写。
    #[must_use]
    pub fn number_uniqueness_key(number: &str) -> Option<String> {
        let trimmed = number.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_ascii_lowercase())
        }
    }

    /// 是否没有任何有效内容（全空 ⇒ 规范化为 `None`，不落空条目）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.number.is_empty() && self.notes.is_empty() && !self.standby
    }

    /// 校验文本字段（不含控制/零宽字符，长度有界）与 standby 无非法值。
    ///
    /// 空串是清除该字段的规范形（与 `null` 同义，落盘时整条 cue 规范化
    /// 为 `None`）；非空但纯空白不是清除，必须响亮拒绝而不是原样持久化
    /// （ISS-MY9WZ6LI-4E1FD4）。`name`/`number` 是单行标识，tab 等控制
    /// 字符一律拒绝；`notes` 允许多行文本（`\n`/`\r`/`\t`）。字符口径
    /// 与显示名守卫共用 [`is_invisible_or_control`]，含 U+2028/U+2029
    /// 行/段分隔符（T-FIX-2021197：非控制字符却能拆 cueSheetText 的
    /// 行，`notes` 亦不放行，换行请用 `\n`）。超长单独报实际长度与
    /// 上限，不复用空/空白/控制字符的文案。
    pub fn validate(&self) -> Result<(), ModelError> {
        const MAX_CUE_NAME: usize = 200;
        const MAX_CUE_NUMBER: usize = 64;
        const MAX_CUE_NOTES: usize = 2000;
        for (field, text, max, multiline) in [
            ("placementCue.name", self.name.as_str(), MAX_CUE_NAME, false),
            (
                "placementCue.number",
                self.number.as_str(),
                MAX_CUE_NUMBER,
                false,
            ),
            (
                "placementCue.notes",
                self.notes.as_str(),
                MAX_CUE_NOTES,
                true,
            ),
        ] {
            let len = text.chars().count();
            if len > max {
                return Err(ModelError::NoteTextTooLong { field, len, max });
            }
            if !text.is_empty() && text.trim().is_empty() {
                return Err(ModelError::InvalidDisplayName { field });
            }
            if text.chars().any(|c| {
                is_invisible_or_control(c) && !(multiline && matches!(c, '\n' | '\r' | '\t'))
            }) {
                return Err(ModelError::InvalidDisplayName { field });
            }
        }
        Ok(())
    }
}

/// 工程内重复的 placement cue 编号分组（编号按
/// [`PlacementCue::number_uniqueness_key`] 归一化后比较，placement_ids 升序）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicatePlacementCueNumberGroup {
    /// 归一化唯一性键（trim + ASCII 小写，仅用于比较与披露）。
    pub number_key: String,
    /// 占用该编号的全部现存摆放身份（升序）。
    pub placement_ids: Vec<EntityId>,
}

/// 片段摆放（placement）：把片段池条目放到时间轴上。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipPlacement {
    /// 摆放身份。
    pub id: EntityId,
    /// 指向片段池条目。
    pub clip_id: EntityId,
    /// 起始 tick。
    pub start_tick: u64,
    /// 摆放时值 (tick)，必须非零。
    pub duration_ticks: u64,
    /// 循环配置。
    pub loop_config: LoopConfig,
    /// 是否静音。
    pub muted: bool,
    /// 是否独奏（存在任意独奏摆放时，未独奏摆放全部不发声）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub solo: bool,
    /// 摆放偏移（单位：采样，有符号）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_samples: Option<i32>,
    /// 淡入时长（tick，必须 > 0）。`None` = 不淡入。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in_ticks: Option<u64>,
    /// 淡出时长（tick，必须 > 0）。`None` = 不淡出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out_ticks: Option<u64>,
    /// 素材内起始采样（帧，0 起）。`None` = 从素材第 0 帧开始。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_start_samples: Option<u64>,
}

impl Default for ClipPlacement {
    fn default() -> Self {
        Self {
            id: EntityId::default(),
            clip_id: EntityId::default(),
            start_tick: 0,
            duration_ticks: crate::ids::PPQ,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        }
    }
}

impl ClipPlacement {
    /// 校验摆放自身的取值范围。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.duration_ticks == 0 {
            return Err(ModelError::ZeroDuration);
        }
        if self.start_tick > MAX_TIMELINE_TICK {
            return Err(ModelError::TimelineTickOutOfRange {
                field: "placement.start_tick",
                value: self.start_tick,
                max: MAX_TIMELINE_TICK,
            });
        }
        if self.duration_ticks > MAX_TIMELINE_TICK {
            return Err(ModelError::TimelineTickOutOfRange {
                field: "placement.duration_ticks",
                value: self.duration_ticks,
                max: MAX_TIMELINE_TICK,
            });
        }
        let end_tick = self.start_tick.saturating_add(self.duration_ticks);
        if end_tick > MAX_TIMELINE_TICK {
            return Err(ModelError::TimelineTickOutOfRange {
                field: "placement.end_tick",
                value: end_tick,
                max: MAX_TIMELINE_TICK,
            });
        }
        if let Some(offset) = self.offset_samples
            && !(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES
                ..=crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES)
                .contains(&offset)
        {
            return Err(ModelError::ClipOffsetOutOfRange { value: offset });
        }
        let fade_in = self.fade_in_ticks.unwrap_or(0);
        let fade_out = self.fade_out_ticks.unwrap_or(0);
        if self.fade_in_ticks == Some(0) || self.fade_out_ticks == Some(0) {
            return Err(ModelError::ClipFadeOutOfRange {
                fade_in_ticks: fade_in,
                fade_out_ticks: fade_out,
                duration_ticks: self.duration_ticks,
            });
        }
        if fade_in > self.duration_ticks
            || fade_out > self.duration_ticks
            || fade_in.saturating_add(fade_out) > self.duration_ticks
        {
            return Err(ModelError::ClipFadeOutOfRange {
                fade_in_ticks: fade_in,
                fade_out_ticks: fade_out,
                duration_ticks: self.duration_ticks,
            });
        }
        self.loop_config.validate()?;
        if self.loop_config.enabled && self.loop_config.end_tick > self.duration_ticks {
            return Err(ModelError::ClipLoopOutOfRange {
                start_tick: self.loop_config.start_tick,
                end_tick: self.loop_config.end_tick,
                duration_ticks: self.duration_ticks,
            });
        }
        Ok(())
    }
}

/// 一条 comp（激活）区间：摆放内的一段 tick 改播**另一条候选 take**。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompRegion {
    /// 区间起点（相对摆放起点，含）。
    pub start_tick: u64,
    /// 区间终点（相对摆放起点，不含），必须大于 start_tick。
    pub end_tick: u64,
    /// 本区间要播的候选 take 下标（TakeGroup::takes 的下标）。
    pub take: u32,
}

/// 一条摆放的**多 take 组**：候选录音列表 + 当前激活 take + comp 激活区间。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TakeGroup {
    /// 组身份（必须等于键，即摆放身份）。
    pub id: EntityId,
    /// 候选 take 的片段身份（clip_pool 的键），非空且互不重复。
    pub takes: Vec<EntityId>,
    /// 当前激活 take 在 takes 里的下标。
    pub active_take: u32,
    /// comp 激活区间（空 = 整段都用激活 take）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comp_regions: Vec<CompRegion>,
}

impl TakeGroup {
    /// 取第 take 条候选片段身份；越界返回 None（校验会拒收；渲染分段投影越界时回落激活 take）。
    #[must_use]
    pub fn clip_of(&self, take: u32) -> Option<EntityId> {
        usize::try_from(take)
            .ok()
            .and_then(|index| self.takes.get(index))
            .copied()
    }

    /// 本组当前激活的片段身份；空组返回 None。
    #[must_use]
    pub fn active_clip(&self) -> Option<EntityId> {
        self.clip_of(self.active_take)
    }

    /// 组自身的结构不变量（不含"摆放 clip_id 是否等于激活 take"那条：
    pub fn validate_shape(
        &self,
        clip_pool: &BTreeMap<EntityId, ClipPoolEntry>,
        placement: &ClipPlacement,
    ) -> Result<(), ModelError> {
        if self.takes.is_empty() {
            return Err(ModelError::TakeGroupEmpty {
                placement: placement.id,
            });
        }
        let mut seen: BTreeSet<EntityId> = BTreeSet::new();
        for clip_id in &self.takes {
            if !seen.insert(*clip_id) {
                return Err(ModelError::TakeGroupDuplicateTake {
                    placement: placement.id,
                    clip_id: *clip_id,
                });
            }
            let entry = some_or_return!(
                clip_pool.get(clip_id),
                Err(ModelError::clip_not_found(*clip_id))
            );
            if !matches!(entry.content, ClipContent::Audio { .. }) {
                return Err(ModelError::TakeGroupTakeNotAudio {
                    placement: placement.id,
                    clip_id: *clip_id,
                });
            }
        }
        let count = self.takes.len();
        if usize::try_from(self.active_take).map_or(true, |active| active >= count) {
            return Err(ModelError::TakeIndexOutOfRange {
                placement: placement.id,
                take: self.active_take,
                count,
            });
        }
        if placement.loop_repeat().is_some() {
            return Err(ModelError::TakeGroupOnLoopingPlacement {
                placement: placement.id,
            });
        }
        let duration = placement.duration_ticks.max(1);
        let mut previous_end = 0u64;
        for region in &self.comp_regions {
            if region.start_tick >= region.end_tick || region.end_tick > duration {
                return Err(ModelError::CompRegionOutOfRange {
                    placement: placement.id,
                    start_tick: region.start_tick,
                    end_tick: region.end_tick,
                    duration_ticks: duration,
                });
            }
            if region.start_tick < previous_end {
                return Err(ModelError::CompRegionOverlap {
                    placement: placement.id,
                    start_tick: region.start_tick,
                });
            }
            if usize::try_from(region.take).map_or(true, |take| take >= count) {
                return Err(ModelError::TakeIndexOutOfRange {
                    placement: placement.id,
                    take: region.take,
                    count,
                });
            }
            previous_end = region.end_tick;
        }
        Ok(())
    }
}

/// 一条摆放**投影成可渲染分段**后的一段：绝对 tick 区间 + 解析好的片段身份。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TakeSegment {
    /// 本段要播的片段身份（clip_pool 的键）。
    pub clip_id: EntityId,
    /// 本段起点（绝对 tick，含）。
    pub start_tick: u64,
    /// 本段终点（绝对 tick，不含）。
    pub end_tick: u64,
}

/// 追加一段，并合并相邻的同一片段区间（保持 tick 有序、互不重叠）。
fn push_take_segment(
    out: &mut Vec<TakeSegment>,
    clip_id: EntityId,
    start_tick: u64,
    end_tick: u64,
) {
    if end_tick <= start_tick {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.clip_id == clip_id
        && last.end_tick == start_tick
    {
        last.end_tick = end_tick;
        return;
    }
    out.push(TakeSegment {
        clip_id,
        start_tick,
        end_tick,
    });
}

impl YebanProjectV1 {
    /// 一条摆放的 take 组；没有参与的摆放返回 None（旧工程恒为 None）。
    #[must_use]
    pub fn take_group_of(&self, placement: &ClipPlacement) -> Option<&TakeGroup> {
        self.take_groups.get(&placement.id)
    }

    /// 把一条摆放投影成**可渲染分段**：take 组 + comp 区间解析后的绝对 tick 区间。
    #[must_use]
    pub fn rendered_placement_segments(&self, placement: &ClipPlacement) -> Vec<TakeSegment> {
        let start = placement.start_tick;
        let end = start.saturating_add(placement.duration_ticks.max(1));
        let group = some_or_return!(
            self.take_groups.get(&placement.id),
            vec![TakeSegment {
                clip_id: placement.clip_id,
                start_tick: start,
                end_tick: end,
            }]
        );
        let duration = placement.duration_ticks.max(1);
        let active = group.active_clip().unwrap_or(placement.clip_id);
        let mut segments: Vec<TakeSegment> = Vec::new();
        let mut cursor = 0u64;
        for region in &group.comp_regions {
            let from = region.start_tick.min(duration);
            let to = region.end_tick.min(duration);
            if from > cursor {
                push_take_segment(
                    &mut segments,
                    active,
                    start.saturating_add(cursor),
                    start.saturating_add(from),
                );
            }
            if to > from {
                let clip = group.clip_of(region.take).unwrap_or(active);
                push_take_segment(
                    &mut segments,
                    clip,
                    start.saturating_add(from),
                    start.saturating_add(to),
                );
            }
            cursor = cursor.max(to);
        }
        if cursor < duration {
            push_take_segment(
                &mut segments,
                active,
                start.saturating_add(cursor),
                start.saturating_add(duration),
            );
        }
        if segments.is_empty() {
            vec![TakeSegment {
                clip_id: active,
                start_tick: start,
                end_tick: end,
            }]
        } else {
            segments
        }
    }
}

/// 音轨的**采样器绑定**：这条轨用**哪一份外部采样器定义文件**（今天只有 SFZ）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SamplerBinding {
    /// 采样器定义文件路径（原样留痕，⛔ 模型不解析、不规范化、不查存在性）。
    pub path: String,
    /// ⭐ **手动八度覆盖**（阶段 2 (c)，半音；设计 `docs/ledger/sfz-core-notes.md` §14.4）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_octave_override: Option<i32>,
}

impl SamplerBinding {
    /// 合法的八度覆盖档（半音）：覆盖是**八度**概念，非八度值无意义。
    pub const OCTAVE_OVERRIDE_STEPS: [i32; 5] = [-24, -12, 0, 12, 24];

    /// 一个值是不是合法的八度覆盖档（写入侧校验与应用侧防御共用）。
    #[must_use]
    pub fn is_valid_octave_override(value: i32) -> bool {
        Self::OCTAVE_OVERRIDE_STEPS.contains(&value)
    }

    /// 应用侧读法：已设且合法 ⇒ `Some(档)`；未设、或存了非法值（手改工程文件
    #[must_use]
    pub fn effective_octave_override(&self) -> Option<i32> {
        self.note_octave_override
            .filter(|value| Self::is_valid_octave_override(*value))
    }
}

/// 一条音轨至多容纳的逐件链组数 (设计 R3：组数硬上限，超限响亮拒绝)。
pub const MAX_LANE_CHAINS_PER_TRACK: usize = 16;

/// 逐件链增益的合法值域下限（dB）：−60 dB 的线性系数是 0.001，
pub const LANE_CHAIN_GAIN_DB_MIN: f32 = -60.0;

/// 逐件链增益的合法值域上限（dB）：逐件相对电平的抬升上限，
pub const LANE_CHAIN_GAIN_DB_MAX: f32 = 24.0;

/// 音轨声相模式（P1-5）：默认 `StereoBalance`（逐声道衰减）；`TruePan` 用 2×2 矩阵折叠对侧声道，
/// 硬左/硬右时立体声内容不会完全消失。
#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub enum PanMode {
    /// 传统立体声平衡：硬左只留左声道乘 1、右声道乘 0。
    #[default]
    StereoBalance,
    /// 真声相（2×2 折叠矩阵）：对侧声道按比例折入目标声道，保持双单声道不削波。
    TruePan,
}

impl PanMode {
    /// 是否为缺省值（供 serde `skip_serializing_if` 使用）。
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::StereoBalance)
    }
}

/// 逐件（per-lane）处理链：按 GM 键组寻址的一条独立设备链。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LaneChainDef {
    /// 本组覆盖的 GM 键（严格升序、非空）。
    pub keys: Vec<u8>,
    /// 组名（生成来源的 lane 组名，如 `hats`；亦作计划文本与诊断的指称）。
    pub name: String,
    /// 本组的设备链（有序；设备形态与音轨设备链相同）。
    pub devices: Vec<DeviceDefinition>,
    /// 本组声相覆盖（`None` = 不覆盖，跟随命中声部的 SFZ 声像求值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f32>,
    /// 本组增益覆盖（dB；`None` = 不覆盖，组信号以原电平通过）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f32>,
    /// 本组静音（缺省 `false`）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mute: bool,
    /// 本组独奏（缺省 `false`）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub solo: bool,
}

/// 校验一组逐件链的规范化形态（组数上限、组内升序非空、组间不重叠、
pub fn validate_lane_chains(chains: &[LaneChainDef]) -> Result<(), ModelError> {
    if chains.len() > MAX_LANE_CHAINS_PER_TRACK {
        return Err(ModelError::LaneChainCountOutOfRange {
            count: chains.len(),
            max: MAX_LANE_CHAINS_PER_TRACK,
        });
    }
    let mut previous_first: Option<u8> = None;
    let mut claimed: Vec<u8> = Vec::new();
    for chain in chains {
        let first = some_or_return!(
            chain.keys.first(),
            Err(ModelError::LaneChainKeysEmpty {
                name: chain.name.clone(),
            })
        );
        for pair in chain.keys.windows(2) {
            if pair[0] >= pair[1] {
                return Err(ModelError::LaneChainKeysNotAscending {
                    name: chain.name.clone(),
                });
            }
        }
        if let Some(previous) = previous_first
            && *first <= previous
        {
            return Err(ModelError::LaneChainsNotOrdered);
        }
        previous_first = Some(*first);
        for key in &chain.keys {
            if claimed.contains(key) {
                return Err(ModelError::LaneChainKeyOverlap { key: *key });
            }
            claimed.push(*key);
        }
        for device in &chain.devices {
            device.validate()?;
            if device.latency_samples != 0 {
                return Err(ModelError::LaneChainDeviceLatency {
                    name: chain.name.clone(),
                    device: device.id,
                    latency: device.latency_samples,
                });
            }
        }
        if let Some(pan) = chain.pan {
            if !pan.is_finite() {
                return Err(ModelError::non_finite(
                    "track.lane_chains.pan",
                    f64::from(pan),
                ));
            }
            if !(-1.0..=1.0).contains(&pan) {
                return Err(ModelError::LaneChainPanOutOfRange {
                    name: chain.name.clone(),
                    value: pan,
                });
            }
        }
        if let Some(gain_db) = chain.gain_db {
            if !gain_db.is_finite() {
                return Err(ModelError::non_finite(
                    "track.lane_chains.gain_db",
                    f64::from(gain_db),
                ));
            }
            if !(LANE_CHAIN_GAIN_DB_MIN..=LANE_CHAIN_GAIN_DB_MAX).contains(&gain_db) {
                return Err(ModelError::LaneChainGainOutOfRange {
                    name: chain.name.clone(),
                    value: gain_db,
                });
            }
        }
    }
    Ok(())
}

/// Per-track hardware input routing for simultaneous multi-track recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum TrackInputRouting {
    /// Capture a single hardware input channel (0-based).
    Mono {
        /// 0-based hardware channel index.
        channel: u16,
    },
    /// Capture a contiguous stereo pair `(start_channel, start_channel + 1)`.
    StereoPair {
        /// 0-based starting hardware channel index.
        start_channel: u16,
    },
}

/// 音轨 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TrackV3 {
    /// 音轨身份。
    pub id: EntityId,
    /// 显示名。
    pub name: String,
    /// 音轨类型。
    pub kind: TrackKind,
    /// 音量 (dB)。
    pub volume_db: f32,
    /// 声相 -1.0..=1.0。
    pub pan: f32,
    /// 声相模式（缺省 `StereoBalance`，序列化时省略）。
    #[serde(default, skip_serializing_if = "PanMode::is_default")]
    pub pan_mode: PanMode,
    /// 静音。
    pub mute: bool,
    /// 独奏。
    pub solo: bool,
    /// 独奏安全（不被其它轨的 solo 静音）。
    pub solo_safe: bool,
    /// 轨延时（单位：采样，有符号）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_samples: Option<i32>,
    /// 极性反转（这条轨的输出乘 -1）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert_polarity: Option<bool>,
    /// 轨级调律偏移（单位：音分，有符号；恒定，全轨音符共用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tune_offset_cents: Option<f64>,
    /// 录音就绪（arm，T-FIX-2005076）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armed: Option<bool>,
    /// Per-track hardware input routing for simultaneous multi-track recording.
    /// 接受 MCP 回读拼写 `inputChannels`（与项目规范字段同义），避免回写文件时被当未知键丢弃。
    #[serde(
        default,
        alias = "inputChannels",
        skip_serializing_if = "Option::is_none"
    )]
    pub input_channels: Option<TrackInputRouting>,
    /// 轨道冻结（T-FIX-2005087，冻结 S1 模型地基）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<bool>,
    /// 所属折叠文件夹（**仅界面语义**）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<EntityId>,
    /// 该轨作为文件夹时是否折叠（**仅界面语义**，T-FIX-2006437）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_collapsed: Option<bool>,
    /// 界面色标。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// 采样器绑定（这条轨用哪一份外部采样器定义文件）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<SamplerBinding>,
    /// 预制状态（这条轨当前用的预制、旁通与默认加载开关，设计稿 §2.6）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Box<crate::preset::TrackPresetState>>,
    /// MIDI 导入携带的 Program Change 音色号（0..=127）；导出沿用，
    /// 不再凭轨名关键词猜测改写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_program: Option<u8>,
    /// 设备链（有序）。
    pub devices: Vec<DeviceDefinition>,
    /// 逐件（per-lane）处理链组（按 GM 键组寻址，见 [`LaneChainDef`]）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lane_chains: Vec<LaneChainDef>,
    /// 宏。
    pub macros: Vec<MacroParameter>,
    /// 自动化泳道集合（`BTreeMap`，键为目标）[MODEL-AST-003]。
    #[serde(with = "automation_lane_map")]
    pub automation_lanes: BTreeMap<AutomationTarget, AutomationLane>,
    /// 时间轴摆放集合（`BTreeMap`，键为摆放身份）[MODEL-AST-003]。
    pub clips: BTreeMap<EntityId, ClipPlacement>,
}

impl Default for TrackV3 {
    fn default() -> Self {
        Self {
            id: EntityId::default(),
            name: "Track".to_owned(),
            kind: TrackKind::default(),
            volume_db: 0.0,
            pan: 0.0,
            pan_mode: PanMode::StereoBalance,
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
            color: None,
            sampler: None,
            preset: None,
            midi_program: None,
            devices: Vec::new(),
            lane_chains: Vec::new(),
            macros: Vec::new(),
            automation_lanes: BTreeMap::new(),
            clips: BTreeMap::new(),
        }
    }
}

impl TrackV3 {
    /// 这条轨**当前是否待录**（[`Self::armed`] 的解出值，T-FIX-2005076）。
    #[must_use]
    pub fn is_armed(&self) -> bool {
        self.armed.unwrap_or(false)
    }

    /// 这条轨**当前是否已冻结**（[`Self::frozen`] 的解出值，T-FIX-2005087）。
    #[must_use]
    pub fn is_frozen(&self) -> bool {
        self.frozen.unwrap_or(false)
    }

    /// 校验音轨自身的取值范围（跨实体引用由 [`YebanProjectV1::validate`] 负责）。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !self.volume_db.is_finite() {
            return Err(ModelError::non_finite(
                "track.volume_db",
                f64::from(self.volume_db),
            ));
        }
        // Note: Op::SetParam / Op::SetRoutingGain enforce NOMINAL_GAIN_MIN_DB..=NOMINAL_GAIN_MAX_DB;
        // TrackV3::validate allows extreme finite values so engine finite-guard tests (synth_rt_zero_alloc J21)
        // can pass 770.0 dB through model validation.
        if !self.pan.is_finite() {
            return Err(ModelError::non_finite("track.pan", f64::from(self.pan)));
        }
        if !(-1.0..=1.0).contains(&self.pan) {
            return Err(ModelError::PanOutOfRange { value: self.pan });
        }
        if let Some(program) = self.midi_program
            && program > 127
        {
            return Err(ModelError::MidiProgramOutOfRange { value: program });
        }
        if let Some(delay) = self.delay_samples
            && !(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES
                ..=crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES)
                .contains(&delay)
        {
            return Err(ModelError::TrackDelayOutOfRange { value: delay });
        }
        if let Some(cents) = self.tune_offset_cents {
            if !cents.is_finite() {
                return Err(ModelError::non_finite("track.tune_offset_cents", cents));
            }
            if !(-crate::music::TRACK_TUNE_MAX_ABS_CENTS..=crate::music::TRACK_TUNE_MAX_ABS_CENTS)
                .contains(&cents)
            {
                return Err(ModelError::TrackTuneOutOfRange { value: cents });
            }
        }
        for device in &self.devices {
            device.validate()?;
        }
        validate_lane_chains(&self.lane_chains)?;
        if let Some(preset) = &self.preset
            && let Some(previous) = &preset.previous
        {
            for macro_parameter in &previous.macros {
                macro_parameter.validate()?;
            }
        }
        for macro_parameter in &self.macros {
            macro_parameter.validate()?;
        }
        for (target, lane) in &self.automation_lanes {
            if *target != lane.target {
                return Err(ModelError::AutomationLaneTargetMismatch {
                    key: format!("{target:?}"),
                    embedded: format!("{:?}", lane.target),
                });
            }
            if target.track_id() != self.id {
                return Err(ModelError::AutomationLaneTargetMismatch {
                    key: self.id.to_canonical_string(),
                    embedded: target.track_id().to_canonical_string(),
                });
            }
            lane.validate()?;
        }
        for (placement_id, placement) in &self.clips {
            if *placement_id != placement.id {
                return Err(ModelError::entity_key_mismatch(*placement_id, placement.id));
            }
            placement.validate()?;
        }
        Ok(())
    }
}

/// 曲式段落。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SectionV3 {
    /// 段落身份。
    pub id: EntityId,
    /// 段落名（如 `Intro` / `Drop`）。
    pub name: String,
    /// 起始 tick。
    pub start_tick: u64,
    /// 结束 tick。
    pub end_tick: u64,
    /// 界面色标。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

impl SectionV3 {
    /// 校验段落区间。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.end_tick <= self.start_tick {
            return Err(ModelError::ZeroDuration);
        }
        if self.start_tick > MAX_TIMELINE_TICK {
            return Err(ModelError::TimelineTickOutOfRange {
                field: "section.start_tick",
                value: self.start_tick,
                max: MAX_TIMELINE_TICK,
            });
        }
        if self.end_tick > MAX_TIMELINE_TICK {
            return Err(ModelError::TimelineTickOutOfRange {
                field: "section.end_tick",
                value: self.end_tick,
                max: MAX_TIMELINE_TICK,
            });
        }
        Ok(())
    }
}

/// 场景（Session View 卡片行）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneV3 {
    /// 场景身份。
    pub id: EntityId,
    /// 场景名。
    pub name: String,
    /// 场景速度覆盖（`None` 表示跟随工程速度）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<f64>,
    /// 界面色标。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Session 插槽：`音轨身份 → 该轨上的一条摆放身份`。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub slots: BTreeMap<EntityId, EntityId>,
}

impl SceneV3 {
    /// 校验速度覆盖范围。
    pub fn validate(&self) -> Result<(), ModelError> {
        if let Some(tempo) = self.tempo {
            if !tempo.is_finite() {
                return Err(ModelError::non_finite("scene.tempo", tempo));
            }
            if !(MIN_BPM..=MAX_BPM).contains(&tempo) {
                return Err(ModelError::bpm_out_of_range(tempo));
            }
        }
        Ok(())
    }
}

/// 路由类型 [MODEL-AST-004]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoutingKind {
    /// 音轨 → 总线。
    #[default]
    TrackToBus,
    /// 总线 → 主输出。
    BusToMaster,
    /// 发送 → 辅助返回。
    SendToAux,
    /// 侧链：**键输入**（key input），⛔ 不是音频连接。
    Sidechain,
}

/// 路由边 [MODEL-AST-004]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct RoutingEdge {
    /// 边身份。
    pub id: EntityId,
    /// 源节点（音轨/总线身份）。
    pub source_node: EntityId,
    /// 目标节点（音轨/总线身份）。
    pub destination_node: EntityId,
    /// 路由类型。
    pub kind: RoutingKind,
    /// 该边的增益 (dB)；`None` 表示单位增益。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f32>,
    /// 侧链边的**源 lane 键**（逐件＋侧链期 4）：`Some(key)` 表示键信号
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_lane: Option<u8>,
    /// 侧链边的**目的 lane 键**（逐件＋侧链期 4）：`Some(key)` 表示键只喂
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_lane: Option<u8>,
}

impl RoutingEdge {
    /// 校验边的数值有限性。
    pub fn validate(&self) -> Result<(), ModelError> {
        let same_lane_or_node = matches!(
            (self.source_lane, self.dest_lane),
            (Some(s), Some(d)) if s == d
        ) || self.source_lane.is_none()
            || self.dest_lane.is_none();
        if self.kind == RoutingKind::Sidechain
            && self.source_node == self.destination_node
            && same_lane_or_node
        {
            return Err(ModelError::SidechainSelfLoop {
                edge: self.id,
                node: self.source_node,
            });
        }
        if let Some(gain_db) = self.gain_db {
            if !gain_db.is_finite() {
                return Err(ModelError::non_finite(
                    "routing.edge.gain_db",
                    f64::from(gain_db),
                ));
            }
            if !(crate::automation::NOMINAL_GAIN_MIN_DB..=crate::automation::NOMINAL_GAIN_MAX_DB)
                .contains(&gain_db)
            {
                return Err(ModelError::GainOutOfRange { value: gain_db });
            }
        }
        let lane_ok = match self.kind {
            RoutingKind::Sidechain => true,
            RoutingKind::SendToAux => self.dest_lane.is_none(),
            RoutingKind::TrackToBus | RoutingKind::BusToMaster => {
                self.source_lane.is_none() && self.dest_lane.is_none()
            }
        };
        if !lane_ok {
            return Err(ModelError::RoutingLaneEndpointsOnNonSidechain { edge: self.id });
        }
        Ok(())
    }

    /// 校验端点种类矩阵（T-FIX-2019767，审计 R1747-2）：口径与 GUI
    /// `route_connect_ops` 一致，文档校验与 `Op::ConnectRouting`
    /// 前置共用这一处定义。非法边响亮报错，不静默丢弃/迁移/近似。
    pub fn validate_endpoint_kinds(
        &self,
        source_kind: TrackKind,
        destination_kind: TrackKind,
    ) -> Result<(), ModelError> {
        use TrackKind::{Audio, AuxReturn, Master, Midi};
        match self.kind {
            RoutingKind::SendToAux if matches!(source_kind, AuxReturn | Master) => {
                return Err(ModelError::SendSourceIsBus {
                    bus: self.source_node,
                });
            }
            RoutingKind::Sidechain if matches!(source_kind, AuxReturn | Master) => {
                return Err(ModelError::SidechainSourceIsBus {
                    bus: self.source_node,
                });
            }
            RoutingKind::Sidechain if destination_kind == Master => {
                return Err(ModelError::SidechainDestinationIsMaster {
                    master: self.destination_node,
                });
            }
            _ => {}
        }
        let allowed = match self.kind {
            RoutingKind::SendToAux => {
                matches!(source_kind, Midi | Audio) && destination_kind == AuxReturn
            }
            RoutingKind::BusToMaster => source_kind == AuxReturn && destination_kind == Master,
            RoutingKind::TrackToBus => {
                matches!(source_kind, Midi | Audio)
                    && matches!(destination_kind, AuxReturn | Master)
            }
            // 侧链两条守卫已在上面判完（源非总线、目的非 Master）。
            RoutingKind::Sidechain => true,
        };
        if allowed {
            Ok(())
        } else {
            Err(ModelError::RoutingEdgeKindMismatch {
                edge: self.id,
                kind: self.kind,
                source_node: self.source_node,
                source_kind,
                destination_node: self.destination_node,
                destination_kind,
            })
        }
    }

    /// 校验两端是工程里的真实轨并过端点种类矩阵（T-FIX-2020130）：
    /// 幻影端点响亮拒绝，`Op::ConnectRouting` 与工程加载校验共用
    /// 这一处定义，避免幻影目的边吞掉默认直连主总线。
    pub fn validate_endpoints(
        &self,
        tracks: &BTreeMap<EntityId, TrackV3>,
    ) -> Result<(), ModelError> {
        let source =
            tracks
                .get(&self.source_node)
                .ok_or(ModelError::RoutingEdgePhantomEndpoint {
                    edge: self.id,
                    node: self.source_node,
                })?;
        let destination =
            tracks
                .get(&self.destination_node)
                .ok_or(ModelError::RoutingEdgePhantomEndpoint {
                    edge: self.id,
                    node: self.destination_node,
                })?;
        self.validate_endpoint_kinds(source.kind, destination.kind)
    }
}

/// 唯一声学路由真理源 [MODEL-AST-004, ROAD-M1-002]。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingGraph {
    /// 参与路由的节点身份列表（音轨/总线）。**恒按字典序** [MODEL-AST-003]：
    pub nodes: Vec<EntityId>,
    /// 路由边集合，键为边身份。
    pub edges: BTreeMap<EntityId, RoutingEdge>,
}

impl RoutingGraph {
    /// 把 `nodes` 排到字典序，返回**是否改动了顺序**。
    pub fn sort_nodes(&mut self) -> bool {
        if self.nodes.is_sorted() {
            return false;
        }
        self.nodes.sort();
        true
    }

    /// 路由图里的非侧链音频边 `(source_node, destination_node)`（`Sidechain` 不载音频）。
    #[must_use]
    pub fn audio_edges(&self) -> Vec<(EntityId, EntityId)> {
        self.edges
            .values()
            .filter(|edge| edge.kind != RoutingKind::Sidechain)
            .map(|edge| (edge.source_node, edge.destination_node))
            .collect()
    }

    /// 沿给定音频边集**反向**可达的节点集（含起点自身；CSR 邻接表 `O((V + E) log V)`）。
    #[must_use]
    pub fn reachable_reverse(
        edges: &[(EntityId, EntityId)],
        start: EntityId,
    ) -> BTreeSet<EntityId> {
        let mut nodes: Vec<EntityId> = Vec::with_capacity(edges.len() * 2 + 1);
        nodes.push(start);
        for &(source, destination) in edges {
            nodes.push(source);
            nodes.push(destination);
        }
        nodes.sort_unstable();
        nodes.dedup();
        let n = nodes.len();
        let mut offsets = vec![0usize; n + 1];
        for &(_, destination) in edges {
            let dst = nodes.binary_search(&destination).unwrap();
            offsets[dst + 1] += 1;
        }
        for i in 0..n {
            offsets[i + 1] += offsets[i];
        }
        let mut cursor = offsets[..n].to_vec();
        let mut sources = vec![0usize; edges.len()];
        for &(source, destination) in edges {
            let src = nodes.binary_search(&source).unwrap();
            let dst = nodes.binary_search(&destination).unwrap();
            sources[cursor[dst]] = src;
            cursor[dst] += 1;
        }
        let start_idx = nodes.binary_search(&start).unwrap();
        let mut visited = vec![false; n];
        visited[start_idx] = true;
        let mut frontier = vec![start_idx];
        while let Some(node) = frontier.pop() {
            for &src in &sources[offsets[node]..offsets[node + 1]] {
                if !visited[src] {
                    visited[src] = true;
                    frontier.push(src);
                }
            }
        }
        let mut seen = BTreeSet::new();
        for (idx, &is_vis) in visited.iter().enumerate() {
            if is_vis {
                seen.insert(nodes[idx]);
            }
        }
        seen
    }

    /// 沿给定音频边集**正向**可达的节点集（含起点自身；CSR 邻接表 `O((V + E) log V)`）。
    #[must_use]
    pub fn reachable_forward(
        edges: &[(EntityId, EntityId)],
        start: EntityId,
    ) -> BTreeSet<EntityId> {
        let mut nodes: Vec<EntityId> = Vec::with_capacity(edges.len() * 2 + 1);
        nodes.push(start);
        for &(source, destination) in edges {
            nodes.push(source);
            nodes.push(destination);
        }
        nodes.sort_unstable();
        nodes.dedup();
        let n = nodes.len();
        let mut offsets = vec![0usize; n + 1];
        for &(source, _) in edges {
            let src = nodes.binary_search(&source).unwrap();
            offsets[src + 1] += 1;
        }
        for i in 0..n {
            offsets[i + 1] += offsets[i];
        }
        let mut cursor = offsets[..n].to_vec();
        let mut dests = vec![0usize; edges.len()];
        for &(source, destination) in edges {
            let src = nodes.binary_search(&source).unwrap();
            let dst = nodes.binary_search(&destination).unwrap();
            dests[cursor[src]] = dst;
            cursor[src] += 1;
        }
        let start_idx = nodes.binary_search(&start).unwrap();
        let mut visited = vec![false; n];
        visited[start_idx] = true;
        let mut frontier = vec![start_idx];
        while let Some(node) = frontier.pop() {
            for &dst in &dests[offsets[node]..offsets[node + 1]] {
                if !visited[dst] {
                    visited[dst] = true;
                    frontier.push(dst);
                }
            }
        }
        let mut seen = BTreeSet::new();
        for (idx, &is_vis) in visited.iter().enumerate() {
            if is_vis {
                seen.insert(nodes[idx]);
            }
        }
        seen
    }

    /// 检查非侧链音频边中是否存在从 `start` 到 `target` 的有向路径（命中即短路，CSR `O((V + E) log V)`）。
    #[must_use]
    pub fn has_audio_path(&self, start: EntityId, target: EntityId) -> bool {
        if start == target {
            return true;
        }
        if self.edges.len() <= 32 {
            let mut seen = BTreeSet::from([start]);
            let mut frontier = vec![start];
            while let Some(node) = frontier.pop() {
                for edge in self.edges.values() {
                    if edge.kind == RoutingKind::Sidechain || edge.source_node != node {
                        continue;
                    }
                    if edge.destination_node == target {
                        return true;
                    }
                    if seen.insert(edge.destination_node) {
                        frontier.push(edge.destination_node);
                    }
                }
            }
            return false;
        }
        let mut nodes: Vec<EntityId> = Vec::with_capacity(self.edges.len() * 2 + 2);
        nodes.push(start);
        nodes.push(target);
        for edge in self.edges.values() {
            if edge.kind != RoutingKind::Sidechain {
                nodes.push(edge.source_node);
                nodes.push(edge.destination_node);
            }
        }
        nodes.sort_unstable();
        nodes.dedup();
        let n = nodes.len();
        let mut offsets = vec![0usize; n + 1];
        let mut audio_edges = 0usize;
        for edge in self.edges.values() {
            if edge.kind == RoutingKind::Sidechain {
                continue;
            }
            let src = nodes.binary_search(&edge.source_node).unwrap();
            offsets[src + 1] += 1;
            audio_edges += 1;
        }
        for i in 0..n {
            offsets[i + 1] += offsets[i];
        }
        let mut cursor = offsets[..n].to_vec();
        let mut dests = vec![0usize; audio_edges];
        for edge in self.edges.values() {
            if edge.kind == RoutingKind::Sidechain {
                continue;
            }
            let src = nodes.binary_search(&edge.source_node).unwrap();
            let dst = nodes.binary_search(&edge.destination_node).unwrap();
            dests[cursor[src]] = dst;
            cursor[src] += 1;
        }
        let start_idx = nodes.binary_search(&start).unwrap();
        let target_idx = nodes.binary_search(&target).unwrap();
        let mut visited = vec![false; n];
        visited[start_idx] = true;
        let mut frontier = vec![start_idx];
        while let Some(node) = frontier.pop() {
            for &dst in &dests[offsets[node]..offsets[node + 1]] {
                if dst == target_idx {
                    return true;
                }
                if !visited[dst] {
                    visited[dst] = true;
                    frontier.push(dst);
                }
            }
        }
        false
    }

    /// 按端点、类型与可选车道查找已有路由边。
    #[must_use]
    pub fn find_edge(
        &self,
        source: EntityId,
        destination: EntityId,
        kind: RoutingKind,
        source_lane: Option<u8>,
        dest_lane: Option<u8>,
    ) -> Option<&RoutingEdge> {
        self.edges.values().find(|edge| {
            edge.source_node == source
                && edge.destination_node == destination
                && edge.kind == kind
                && edge.source_lane == source_lane
                && edge.dest_lane == dest_lane
        })
    }

    /// 判断是否存在指定端点与类型的路由边（忽略车道字段）。
    #[must_use]
    pub fn has_edge(&self, source: EntityId, destination: EntityId, kind: RoutingKind) -> bool {
        self.edges.values().any(|edge| {
            edge.source_node == source && edge.destination_node == destination && edge.kind == kind
        })
    }

    /// 校验图自洽性。
    pub fn validate(&self) -> Result<(), ModelError> {
        let n = self.nodes.len();
        let mut sorted: Vec<(EntityId, usize)> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        sorted.sort_unstable_by_key(|&(id, _)| id);
        for pair in sorted.windows(2) {
            if pair[0].0 == pair[1].0 {
                return Err(ModelError::duplicate_entity_id(pair[0].0));
            }
        }
        let lookup = |id: EntityId| -> Option<usize> {
            sorted
                .binary_search_by_key(&id, |&(nid, _)| nid)
                .ok()
                .map(|pos| sorted[pos].1)
        };
        let mut adj_counts = vec![0usize; n];
        let mut edge_pairs: Vec<(usize, usize)> = Vec::with_capacity(self.edges.len());
        for (key, edge) in &self.edges {
            if *key != edge.id {
                return Err(ModelError::entity_key_mismatch(*key, edge.id));
            }
            let src = lookup(edge.source_node)
                .ok_or_else(|| ModelError::routing_node_not_found(edge.source_node))?;
            let dst = lookup(edge.destination_node)
                .ok_or_else(|| ModelError::routing_node_not_found(edge.destination_node))?;
            edge.validate()?;
            if edge.kind != RoutingKind::Sidechain {
                adj_counts[src] += 1;
                edge_pairs.push((src, dst));
            }
        }
        // 重复边去重（T-FIX-2019767，审计 R1747-2 G2）：键含 lane，
        // Sidechain 不同 lane 同端点是合法边，不误拒。
        type EdgeKey = (EntityId, EntityId, u8, Option<u8>, Option<u8>);
        let mut seen_edges: BTreeMap<EdgeKey, EntityId> = BTreeMap::new();
        for edge in self.edges.values() {
            let key = (
                edge.source_node,
                edge.destination_node,
                edge.kind as u8,
                edge.source_lane,
                edge.dest_lane,
            );
            if let Some(existing_edge) = seen_edges.insert(key, edge.id) {
                return Err(ModelError::RoutingEdgeDuplicate {
                    edge: edge.id,
                    existing_edge,
                });
            }
        }
        if let Some(path) = self.audio_cycle_path_dense(n, &adj_counts, &edge_pairs) {
            return Err(ModelError::RoutingCycle { path });
        }
        Ok(())
    }

    /// 只校验**音频路由子图无环**。
    pub fn validate_acyclic(&self) -> Result<(), ModelError> {
        if let Some(path) = self.audio_cycle_path() {
            return Err(ModelError::RoutingCycle { path });
        }
        Ok(())
    }

    /// 找一条音频路由环（闭合路径，首尾同一节点）。
    fn audio_cycle_path(&self) -> Option<Vec<EntityId>> {
        if self.edges.is_empty() || self.nodes.is_empty() {
            return None;
        }
        let n = self.nodes.len();
        let mut sorted: Vec<(EntityId, usize)> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        sorted.sort_unstable_by_key(|&(id, _)| id);
        let lookup = |id: EntityId| -> Option<usize> {
            sorted
                .binary_search_by_key(&id, |&(nid, _)| nid)
                .ok()
                .map(|pos| sorted[pos].1)
        };
        let mut adj_counts = vec![0usize; n];
        let mut edge_pairs: Vec<(usize, usize)> = Vec::with_capacity(self.edges.len());
        for edge in self.edges.values() {
            if edge.kind == RoutingKind::Sidechain {
                continue;
            }
            if let (Some(src), Some(dst)) =
                (lookup(edge.source_node), lookup(edge.destination_node))
            {
                adj_counts[src] += 1;
                edge_pairs.push((src, dst));
            }
        }
        self.audio_cycle_path_dense(n, &adj_counts, &edge_pairs)
    }

    /// CSR 密集整数索引 DFS 环检测（零 `BTreeMap`/`BTreeSet` 堆查找）。
    fn audio_cycle_path_dense(
        &self,
        n: usize,
        adj_counts: &[usize],
        edge_pairs: &[(usize, usize)],
    ) -> Option<Vec<EntityId>> {
        if edge_pairs.is_empty() || n == 0 {
            return None;
        }
        let mut offsets = vec![0usize; n + 1];
        for i in 0..n {
            offsets[i + 1] = offsets[i] + adj_counts[i];
        }
        let mut neighbors = vec![0usize; edge_pairs.len()];
        let mut cursor = offsets[..n].to_vec();
        for &(src, dst) in edge_pairs {
            neighbors[cursor[src]] = dst;
            cursor[src] += 1;
        }

        let mut state = vec![0u8; n];
        let mut positions = vec![usize::MAX; n];
        let mut stack: Vec<(usize, usize)> = Vec::with_capacity(n.min(64));
        let mut path: Vec<usize> = Vec::with_capacity(n.min(64));

        for start in 0..n {
            if state[start] != 0 {
                continue;
            }
            state[start] = 1;
            positions[start] = 0;
            path.clear();
            path.push(start);
            stack.clear();
            stack.push((start, offsets[start]));

            while let Some(&mut (node, ref mut next_pos)) = stack.last_mut() {
                let end = offsets[node + 1];
                if *next_pos >= end {
                    state[node] = 2;
                    positions[node] = usize::MAX;
                    path.pop();
                    stack.pop();
                    continue;
                }
                let next = neighbors[*next_pos];
                *next_pos += 1;
                match state[next] {
                    0 => {
                        state[next] = 1;
                        positions[next] = path.len();
                        path.push(next);
                        stack.push((next, offsets[next]));
                    }
                    1 => {
                        let cycle_start = positions[next];
                        if cycle_start != usize::MAX {
                            let mut cycle: Vec<EntityId> = path[cycle_start..]
                                .iter()
                                .map(|&idx| self.nodes[idx])
                                .collect();
                            cycle.push(self.nodes[next]);
                            return Some(cycle);
                        }
                    }
                    _ => {}
                }
            }
        }
        None
    }

    /// 只读访问一条边。
    #[must_use]
    pub fn edge(&self, id: &EntityId) -> Option<&RoutingEdge> {
        self.edges.get(id)
    }
}

/// `RoutingGraph` 的 JSON 中间形态（`edges` 为数组）。
#[derive(Serialize, Deserialize)]
struct RoutingGraphJson {
    nodes: Vec<EntityId>,
    edges: Vec<RoutingEdge>,
}

impl Serialize for RoutingGraph {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let edges: Vec<&RoutingEdge> = self.edges.values().collect();
        let mut state = serializer.serialize_struct("RoutingGraph", 2)?;
        state.serialize_field("nodes", &self.nodes)?;
        state.serialize_field("edges", &edges)?;
        state.end()
    }
}

std::thread_local! {
    /// 供 `read_project_container` 单遍反序列化捕获“落盘时 `routing_graph.nodes` 未排序”的节点数，
    /// 免去为探测节点顺序额外解析整份 `project.json` 一遍。
    static UNSORTED_ROUTING_NODES_HOOK: std::cell::Cell<Option<Option<usize>>> =
        const { std::cell::Cell::new(None) };
}

/// 在单次 `serde_json::from_slice::<YebanProjectV1>` 期间捕获未排序的 `routing_graph.nodes` 长度。
pub(crate) fn with_unsorted_routing_nodes_probe<R>(f: impl FnOnce() -> R) -> (R, Option<usize>) {
    struct Guard(Option<Option<usize>>);
    impl Drop for Guard {
        fn drop(&mut self) {
            UNSORTED_ROUTING_NODES_HOOK.with(|cell| cell.set(self.0));
        }
    }
    let prev = UNSORTED_ROUTING_NODES_HOOK.with(|cell| cell.replace(Some(None)));
    let _guard = Guard(prev);
    let out = f();
    let recorded = UNSORTED_ROUTING_NODES_HOOK.with(|cell| cell.get().flatten());
    (out, recorded)
}

impl<'de> Deserialize<'de> for RoutingGraph {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let json = RoutingGraphJson::deserialize(deserializer)?;
        if !json.nodes.is_sorted() {
            let len = json.nodes.len();
            UNSORTED_ROUTING_NODES_HOOK.with(|cell| {
                if cell.get().is_some() {
                    cell.set(Some(Some(len)));
                }
            });
        }
        let mut edges: BTreeMap<EntityId, RoutingEdge> = BTreeMap::new();
        for edge in json.edges {
            if edges.insert(edge.id, edge).is_some() {
                return Err(serde::de::Error::custom(
                    "duplicate routing edge id in routing_graph.edges",
                ));
            }
        }
        let mut graph = Self {
            nodes: json.nodes,
            edges,
        };
        graph.sort_nodes();
        Ok(graph)
    }
}

/// 资产媒体类型。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaKind {
    /// 音频素材。
    #[default]
    Audio,
    /// MIDI 素材。
    Midi,
    /// 脉冲响应。
    ImpulseResponse,
}

/// 资产元数据（内容寻址池的索引项）[MODEL-AST-007]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AssetMetadata {
    /// 资产内容的 SHA-256（CAS 键）。
    pub hash: AssetHash,
    /// 归档内的原始路径（仅留痕，不参与寻址）。
    pub original_path: String,
    /// 字节长度。
    pub byte_len: u64,
    /// 媒体类型。
    pub media_kind: MediaKind,
    /// 许可标识（`MUST-GATE-014` 要求逐条可查）。
    pub license: String,
    /// 素材的**帧数**（解码后的采样帧；`None` = 未知，旧工程/非 PCM 容器）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u64>,
    /// 素材的**采样率**（Hz；`None` = 未知）。与 [`Self::frames`] 同一条 D43 豁免。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
}

/// 官方工厂采样库相对引用前缀（轻量工程模式下用于标识可按需还原的官方采样）。
pub const FACTORY_REF_PREFIX: &str = "factory://";

impl AssetMetadata {
    /// 构造官方工厂采样引用路径（`"factory://<pack_id>/<relative_path>"`）。
    #[must_use]
    pub fn format_factory_ref(pack_id: &str, relative_path: &str) -> String {
        let rel = relative_path.trim_start_matches('/');
        format!("{FACTORY_REF_PREFIX}{pack_id}/{rel}")
    }

    /// 若本资产属于官方工厂采样库引用，解析出 `(pack_id, relative_path)`。
    #[must_use]
    pub fn factory_ref(&self) -> Option<(&str, &str)> {
        let rest = self.original_path.strip_prefix(FACTORY_REF_PREFIX)?;
        let (pack_id, rel) = rest.split_once('/')?;
        if pack_id.is_empty() || rel.is_empty() {
            return None;
        }
        Some((pack_id, rel))
    }

    /// 本资产是否为官方工厂采样库引用（轻量工程模式下可省略二进制内嵌）。
    #[must_use]
    pub fn is_factory_asset(&self) -> bool {
        self.factory_ref().is_some()
    }
}

/// 顶层工程文档：唯一权威持久化结构 [MODEL-AST-002]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct YebanProjectV1 {
    /// 文档 schema 版本（本写入器产出 [`PROJECT_SCHEMA_VERSION`] = 1）。
    pub schema_version: u32,
    /// 读取本文档所需的**最低**读取器版本。
    pub min_reader_version: u32,
    /// 写入程序版本标记（语义版本字符串，见 ADR-0001 D3）。
    pub writer_version: String,
    /// 工程身份（26 字符 Crockford Base32 ULID）。
    pub id: EntityId,
    /// 作品标题（顶层唯一权威）。
    pub title: String,
    /// 作者。
    #[serde(default)]
    pub author: String,
    /// 工程级许可证（可选；例如 `GPL-3.0-only`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// 工程级署名（可选；清单 author 的 sentence case 形式）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
    /// 速度 20.0..=999.0（顶层唯一权威）。
    pub bpm: f64,
    /// 速度变化映射（tick > 0）。
    pub tempo_map: BTreeMap<u64, f64>,
    /// 拍号（顶层唯一权威）。
    pub time_signature: TimeSignature,
    /// 拍号变化映射（tick > 0）。
    pub time_signature_map: BTreeMap<u64, TimeSignature>,
    /// 调号 [MODEL-AST-002]（遵循 MIDI 标准：升降号数 + 调式）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_signature: Option<KeySignature>,
    /// 音频配置 —— **采样率与声相律的唯一来源**。
    pub audio_config: ProjectAudioConfig,
    /// 确定性随机种子（`probability` 触发判定等算法的跨机一致性）[MODEL-AST-005]。
    pub rng_seed: u64,
    /// 工程元数据。
    pub metadata: ProjectMetadata,
    /// 传输控制配置。
    pub transport: TransportConfig,
    /// 通用播放标记点（按 tick 升序）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<PlaybackMarker>,
    /// 曲式段落集合。
    pub sections: BTreeMap<EntityId, SectionV3>,
    /// 音轨集合 [MODEL-AST-003]。
    pub tracks: BTreeMap<EntityId, TrackV3>,
    /// 轨道**显示顺序**：非主总线轨道的身份，按用户看到的上下顺序排列。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub track_order: Vec<EntityId>,
    /// 多 take / comp 组表：**键 = 摆放身份**，一条摆放至多一组。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub take_groups: BTreeMap<EntityId, TakeGroup>,
    /// 摆放级舞台 cue 身份表：**键 = 摆放身份**（独立于共享片段池）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub placement_cues: BTreeMap<EntityId, PlacementCue>,
    /// 主总线音轨身份。
    pub master_bus_track_id: EntityId,
    /// 唯一声学路由真理源 [MODEL-AST-004]。
    pub routing_graph: RoutingGraph,
    /// 场景集合。
    pub scenes: BTreeMap<EntityId, SceneV3>,
    /// 片段池。
    pub clip_pool: BTreeMap<EntityId, ClipPoolEntry>,
    /// 资产索引（键为内容哈希）。
    pub assets: BTreeMap<AssetHash, AssetMetadata>,
    /// 内嵌采样映射表：渲染根相对路径 → 资产 SHA-256（64 位小写十六进制）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub embedded_samples: BTreeMap<String, String>,
    /// 歌词时间轴：按 `start_tick` 严格升序的一行词（[`crate::lyrics::LyricLine`]）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lyrics: Vec<crate::lyrics::LyricLine>,
    /// Chord annotation markers sorted by `(tick, id)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chords: Vec<ChordMarker>,
    /// General modulation routes (LFO / RandomSnh / EnvFollower).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mod_routes: Vec<ModRoute>,
    /// 同 `schema_version` 的未知顶层字段（来自未升 schema 的更新写入器 / 手改文件）。
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub unknown_fields: BTreeMap<String, serde_json::Value>,
}

impl YebanProjectV1 {
    /// 内容等价（判脏口径）：与 MCP 工程摘要同口径，忽略保存时盖戳的易变字段
    /// `writer_version` 与 `metadata.modified_at_unix_ms`；其余字段逐项结构比较，
    /// 无序列化、无堆分配（撤销/重做回到已保存基线时状态栏据此对齐 `is_dirty`）。
    #[must_use]
    pub fn content_eq(&self, other: &Self) -> bool {
        self.schema_version == other.schema_version
            && self.min_reader_version == other.min_reader_version
            && self.id == other.id
            && self.title == other.title
            && self.author == other.author
            && self.license == other.license
            && self.attribution == other.attribution
            && self.bpm == other.bpm
            && self.tempo_map == other.tempo_map
            && self.time_signature == other.time_signature
            && self.time_signature_map == other.time_signature_map
            && self.key_signature == other.key_signature
            && self.audio_config == other.audio_config
            && self.rng_seed == other.rng_seed
            && self.metadata.description == other.metadata.description
            && self.metadata.created_at_unix_ms == other.metadata.created_at_unix_ms
            && self.metadata.tags == other.metadata.tags
            && self.metadata.unknown_fields == other.metadata.unknown_fields
            && self.transport == other.transport
            && self.markers == other.markers
            && self.sections == other.sections
            && self.tracks == other.tracks
            && self.track_order == other.track_order
            && self.take_groups == other.take_groups
            && self.placement_cues == other.placement_cues
            && self.master_bus_track_id == other.master_bus_track_id
            && self.routing_graph == other.routing_graph
            && self.scenes == other.scenes
            && self.clip_pool == other.clip_pool
            && self.assets == other.assets
            && self.embedded_samples == other.embedded_samples
            && self.lyrics == other.lyrics
            && self.chords == other.chords
            && self.mod_routes == other.mod_routes
            && self.unknown_fields == other.unknown_fields
    }

    /// 非恒等音频变换与「会重复的循环窗口」互斥的**唯一**判定
    /// （T-FIX-2017679 正/反序守卫、T-FIX-2019247 新增摆放与改时长共用）：
    /// 命中时返回该摆放身份，调用方据此响亮拒绝，绝不静默跳过。
    #[must_use]
    pub fn audio_transform_loop_conflict(&self, placement: &ClipPlacement) -> Option<EntityId> {
        placement.loop_repeat()?;
        let transform = self
            .clip_pool
            .get(&placement.clip_id)
            .and_then(|entry| entry.content.audio_transform())?;
        (!transform.is_identity()).then_some(placement.id)
    }

    /// 从 `from_tick` 出发的下一个标记点（`tick` 严格大于当前位置）。
    #[must_use]
    pub fn marker_after(&self, from_tick: u64) -> Option<&PlaybackMarker> {
        self.markers.iter().find(|marker| marker.tick > from_tick)
    }

    /// 从 `from_tick` 出发的上一个标记点（`tick` 严格小于当前位置）。
    #[must_use]
    pub fn marker_before(&self, from_tick: u64) -> Option<&PlaybackMarker> {
        self.markers
            .iter()
            .rev()
            .find(|marker| marker.tick < from_tick)
    }

    /// 当前 cycle 区间是否合法（两端都在且终点严格大于起点）。
    #[must_use]
    pub const fn has_valid_cycle(&self) -> bool {
        matches!(
            (self.transport.cycle_start_tick, self.transport.cycle_end_tick),
            (Some(start), Some(end)) if end > start
        )
    }
}

impl Default for YebanProjectV1 {
    /// 一个**合法且可读**的空工程（无音轨、无片段、4/4、120 BPM、48 kHz）。
    fn default() -> Self {
        Self {
            schema_version: PROJECT_SCHEMA_VERSION,
            min_reader_version: MIN_READER_VERSION,
            writer_version: DEFAULT_WRITER_VERSION.to_owned(),
            id: EntityId::default(),
            title: "Untitled".to_owned(),
            author: String::new(),
            license: None,
            attribution: None,
            bpm: DEFAULT_BPM,
            tempo_map: BTreeMap::new(),
            time_signature: TimeSignature::default(),
            time_signature_map: BTreeMap::new(),
            key_signature: None,
            audio_config: ProjectAudioConfig::default(),
            rng_seed: DEFAULT_RNG_SEED,
            metadata: ProjectMetadata::default(),
            take_groups: BTreeMap::new(),
            placement_cues: BTreeMap::new(),
            transport: TransportConfig::default(),
            markers: Vec::new(),
            sections: BTreeMap::new(),
            tracks: BTreeMap::new(),
            track_order: Vec::new(),
            master_bus_track_id: EntityId::default(),
            routing_graph: RoutingGraph::default(),
            scenes: BTreeMap::new(),
            clip_pool: BTreeMap::new(),
            assets: BTreeMap::new(),
            embedded_samples: BTreeMap::new(),
            lyrics: Vec::new(),
            chords: Vec::new(),
            mod_routes: Vec::new(),
            unknown_fields: BTreeMap::new(),
        }
    }
}

/// 当前 UNIX 毫秒 —— **创建 / 保存时刻**的唯一取值器（任务单 `#215`）。
/// 时钟早于 Unix 纪元等异常时返回 `0`，保存侧据此响亮告警（T-FIX-2019933）。
#[must_use]
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

impl YebanProjectV1 {
    /// 工程里是否有**非主总线**音轨在独奏。
    #[must_use]
    pub fn any_solo_excluding_master(&self) -> bool {
        self.tracks
            .values()
            .any(|track| track.id != self.master_bus_track_id && track.solo)
    }

    /// Effective mute state including `folder_id` ancestors (bounded against cycles).
    #[must_use]
    pub fn track_effective_mute(&self, track_id: EntityId) -> bool {
        let mut cursor = Some(track_id);
        for _ in 0..=self.tracks.len() {
            let Some(id) = cursor else {
                break;
            };
            let Some(track) = self.tracks.get(&id) else {
                break;
            };
            if track.mute {
                return true;
            }
            cursor = track.folder_id;
        }
        false
    }

    /// Effective solo state including `folder_id` ancestors (bounded against cycles).
    #[must_use]
    pub fn track_effective_solo(&self, track_id: EntityId) -> bool {
        let mut cursor = Some(track_id);
        for _ in 0..=self.tracks.len() {
            let Some(id) = cursor else {
                break;
            };
            let Some(track) = self.tracks.get(&id) else {
                break;
            };
            if track.solo {
                return true;
            }
            cursor = track.folder_id;
        }
        false
    }

    /// Whether a track is audible after cascading folder mute/solo and `solo_safe`,
    /// given a precomputed `any_track_solo = self.any_solo_excluding_master()`.
    #[must_use]
    pub fn track_is_audible_with(&self, track_id: EntityId, any_track_solo: bool) -> bool {
        !self.track_effective_mute(track_id)
            && (!any_track_solo
                || self.track_effective_solo(track_id)
                || self.tracks.get(&track_id).is_some_and(|t| t.solo_safe))
    }

    /// Whether a track is audible after cascading folder mute/solo and `solo_safe`.
    #[must_use]
    pub fn track_is_audible(&self, track_id: EntityId) -> bool {
        !self.track_effective_mute(track_id)
            && (!self.any_solo_excluding_master()
                || self.track_effective_solo(track_id)
                || self.tracks.get(&track_id).is_some_and(|t| t.solo_safe))
    }

    /// 工程里是否有任意摆放处于独奏。
    #[must_use]
    pub fn any_clip_solo(&self) -> bool {
        self.tracks
            .values()
            .any(|track| track.clips.values().any(|placement| placement.solo))
    }

    /// 给定预计算的 `any_clip_solo = self.any_clip_solo()`，判定摆放是否发声（`O(1)`）。
    #[inline]
    #[must_use]
    pub const fn placement_is_audible_with(placement: &ClipPlacement, any_clip_solo: bool) -> bool {
        !placement.muted && (placement.solo || !any_clip_solo)
    }

    /// 一个摆放是否发声：自身未静音，且（无任何独奏摆放 或 自身独奏）。
    #[must_use]
    pub fn placement_is_audible(&self, placement: &ClipPlacement) -> bool {
        !placement.muted && (placement.solo || !self.any_clip_solo())
    }

    /// 零克隆读取 `tick` 处的有效 BPM（避免仅为单点查速克隆整张 `tempo_map`）。
    #[inline]
    #[must_use]
    pub fn bpm_at_tick(&self, tick: u64) -> f64 {
        self.tempo_map
            .range(..=tick)
            .next_back()
            .map_or(self.bpm, |(_, &bpm)| bpm)
    }

    /// 把 `bpm` ＋ `tempo_map` 投影成播放/渲染用的时间基准（`#339`）。
    #[must_use]
    pub fn tempo(&self) -> crate::time_math::TempoMap {
        crate::time_math::TempoMap::new(self.bpm, self.tempo_map.clone())
    }

    /// 把一个**新建**工程的创建时刻写进元数据 —— 全仓**唯一**的写入口（`#215`）。
    /// 新建即最后修改：`modified_at_unix_ms` 同值写入（T-FIX-2019933 F1），
    /// 各新建调用点不必逐处补行。
    pub fn record_creation_time(&mut self, now_unix_ms: u64) {
        self.metadata.created_at_unix_ms = now_unix_ms;
        self.metadata.modified_at_unix_ms = now_unix_ms;
    }

    /// 把一次**保存落盘**的时刻写进元数据 —— `modified_at_unix_ms` 的全仓
    /// **唯一**写入口（T-FIX-2019933 F1）。时钟读不到（`0`）时**不写**并返回
    /// `false`，调用方必须响亮告警，绝不静默写 0 冒充有效时间戳。
    pub fn record_modification_time(&mut self, now_unix_ms: u64) -> bool {
        if now_unix_ms == 0 {
            return false;
        }
        self.metadata.modified_at_unix_ms = now_unix_ms;
        true
    }

    /// 版本门：判断本文档能否被本读取器安全读取 [ROAD-M1-001, RSK-16]。
    pub fn check_readable(&self) -> Result<(), ModelError> {
        if self.schema_version < MIN_SCHEMA_VERSION {
            return Err(ModelError::SchemaVersionTooOld {
                found: self.schema_version,
                required: MIN_SCHEMA_VERSION,
            });
        }
        if self.schema_version > READER_SCHEMA_VERSION {
            return Err(ModelError::SchemaVersionTooNew {
                found: self.schema_version,
                supported: READER_SCHEMA_VERSION,
            });
        }
        if self.min_reader_version > READER_SCHEMA_VERSION {
            return Err(ModelError::ReaderTooOld {
                required: self.min_reader_version,
                actual: READER_SCHEMA_VERSION,
            });
        }
        Ok(())
    }

    /// 工程里已存在的那条主总线轨（T-FIX-2016758）：先认 `master_bus_track_id` 指到的那条，
    /// 否则扫一遍 `kind == TrackKind::Master` 的轨（合法性尚未定型的导入态也能拒住第二条）。
    /// 结果为 `None` 时才是唯一允许新建主总线轨的情形。
    #[must_use]
    pub fn existing_master_bus_track_id(&self) -> Option<EntityId> {
        if !self.master_bus_track_id.is_nil()
            && self
                .tracks
                .get(&self.master_bus_track_id)
                .is_some_and(|track| track.kind == TrackKind::Master)
        {
            return Some(self.master_bus_track_id);
        }
        self.tracks
            .values()
            .find(|track| track.kind == TrackKind::Master)
            .map(|track| track.id)
    }

    /// 为只改 transport/loop/section 的操作构造校验骨架：MIDI 片段音符表置空，
    /// 其余字段完整克隆，避免深拷贝整池音符。仅供不改音符内容的编译模拟使用。
    #[must_use]
    pub fn clone_structural_skeleton(&self) -> Self {
        Self {
            schema_version: self.schema_version,
            min_reader_version: self.min_reader_version,
            writer_version: self.writer_version.clone(),
            id: self.id,
            title: self.title.clone(),
            author: self.author.clone(),
            license: self.license.clone(),
            attribution: self.attribution.clone(),
            bpm: self.bpm,
            tempo_map: self.tempo_map.clone(),
            time_signature: self.time_signature,
            time_signature_map: self.time_signature_map.clone(),
            key_signature: self.key_signature,
            audio_config: self.audio_config,
            rng_seed: self.rng_seed,
            metadata: self.metadata.clone(),
            transport: self.transport,
            markers: self.markers.clone(),
            sections: self.sections.clone(),
            tracks: self.tracks.clone(),
            track_order: self.track_order.clone(),
            take_groups: self.take_groups.clone(),
            placement_cues: self.placement_cues.clone(),
            master_bus_track_id: self.master_bus_track_id,
            routing_graph: self.routing_graph.clone(),
            scenes: self.scenes.clone(),
            clip_pool: self
                .clip_pool
                .iter()
                .map(|(key, entry)| {
                    let content = match &entry.content {
                        ClipContent::Midi { .. } => ClipContent::Midi {
                            notes: BTreeMap::new(),
                        },
                        other => other.clone(),
                    };
                    (
                        *key,
                        ClipPoolEntry {
                            id: entry.id,
                            name: entry.name.clone(),
                            content,
                        },
                    )
                })
                .collect(),
            assets: self.assets.clone(),
            embedded_samples: self.embedded_samples.clone(),
            lyrics: self.lyrics.clone(),
            chords: self.chords.clone(),
            mod_routes: self.mod_routes.clone(),
            unknown_fields: self.unknown_fields.clone(),
        }
    }

    /// 按本批操作范围校验：仅 transport/loop/section 操作跳过整池音符/实体身份全扫，
    /// 只校验 transport 与段落结构；其它任何操作仍走完整 [`Self::validate`]。
    pub fn validate_for_ops(&self, ops: &[crate::ops::Op]) -> Result<(), ModelError> {
        if !crate::ops::ops_are_structural_safe(ops) {
            return self.validate();
        }
        self.transport.validate()?;
        for (key, section) in &self.sections {
            if *key != section.id {
                return Err(ModelError::entity_key_mismatch(*key, section.id));
            }
            section.validate()?;
        }
        Ok(())
    }

    /// 结构校验：全部数值范围与跨实体引用自洽性。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !self.bpm.is_finite() {
            return Err(ModelError::non_finite("bpm", self.bpm));
        }
        if !(MIN_BPM..=MAX_BPM).contains(&self.bpm) {
            return Err(ModelError::bpm_out_of_range(self.bpm));
        }
        for (tick, bpm) in &self.tempo_map {
            if *tick == 0 {
                return Err(ModelError::TempoMapZeroTick { tick: 0 });
            }
            if *tick > MAX_TIMELINE_TICK {
                return Err(ModelError::TimelineTickOutOfRange {
                    field: "tempo_map.tick",
                    value: *tick,
                    max: MAX_TIMELINE_TICK,
                });
            }
            if !bpm.is_finite() {
                return Err(ModelError::non_finite("tempo_map.bpm", *bpm));
            }
            if !(MIN_BPM..=MAX_BPM).contains(bpm) {
                return Err(ModelError::bpm_out_of_range(*bpm));
            }
        }
        self.time_signature.validate()?;
        for (tick, ts) in &self.time_signature_map {
            if *tick == 0 {
                return Err(ModelError::TempoMapZeroTick { tick: 0 });
            }
            if *tick > MAX_TIMELINE_TICK {
                return Err(ModelError::TimelineTickOutOfRange {
                    field: "time_signature_map.tick",
                    value: *tick,
                    max: MAX_TIMELINE_TICK,
                });
            }
            ts.validate()?;
        }
        if let Some(ref ks) = self.key_signature {
            ks.validate()?;
        }
        self.transport.validate()?;
        crate::lyrics::validate_lyrics(&self.lyrics)?;

        self.validate_unique_entity_ids()?;

        if self.tracks.is_empty() {
            if !self.master_bus_track_id.is_nil() {
                return Err(ModelError::track_not_found(self.master_bus_track_id));
            }
        } else {
            let master = self
                .tracks
                .get(&self.master_bus_track_id)
                .ok_or(ModelError::track_not_found(self.master_bus_track_id))?;
            if master.kind != TrackKind::Master {
                return Err(ModelError::MasterBusKindMismatch {
                    id: self.master_bus_track_id,
                });
            }
            if master.is_frozen() {
                return Err(ModelError::MasterBusFrozen {
                    id: self.master_bus_track_id,
                });
            }
            // 容器装载也必须保持主总线唯一（T-FIX-2020819）：否则篡改文件里的
            // 第二条 kind=Master 会成为渲染失效、且删除后无法 undo 的幽灵轨。
            if self.tracks.values().any(|track| {
                track.id != self.master_bus_track_id && track.kind == TrackKind::Master
            }) {
                return Err(ModelError::master_bus_already_present(
                    self.master_bus_track_id,
                ));
            }
        }

        for (key, track) in &self.tracks {
            if *key != track.id {
                return Err(ModelError::entity_key_mismatch(*key, track.id));
            }
            track.validate()?;
            if let Some(folder_id) = track.folder_id {
                self.validate_folder_parent(folder_id)?;
            }
            for placement in track.clips.values() {
                let entry = some_or_return!(
                    self.clip_pool.get(&placement.clip_id),
                    Err(ModelError::clip_not_found(placement.clip_id))
                );
                if matches!(entry.content, ClipContent::Midi { .. })
                    && (placement.fade_in_ticks.is_some() || placement.fade_out_ticks.is_some())
                {
                    return Err(ModelError::ClipFadeOnMidiPlacement {
                        placement: placement.id,
                    });
                }
                if let Some(placement) = self.audio_transform_loop_conflict(placement) {
                    return Err(ModelError::AudioClipTransformOnLoopingPlacement { placement });
                }
            }
        }

        for cue in self.placement_cues.values() {
            cue.validate()?;
        }

        if !self.take_groups.is_empty() {
            let mut owners: BTreeMap<EntityId, (usize, ClipPlacement)> = BTreeMap::new();
            for track in self.tracks.values() {
                for placement in track.clips.values() {
                    if self.take_groups.contains_key(&placement.id) {
                        owners
                            .entry(placement.id)
                            .and_modify(|(count, _)| *count += 1)
                            .or_insert((1, *placement));
                    }
                }
            }
            for (placement_id, group) in &self.take_groups {
                if group.id != *placement_id {
                    return Err(ModelError::entity_key_mismatch(*placement_id, group.id));
                }
                let placement = match owners.get(placement_id) {
                    None => {
                        return Err(ModelError::TakeGroupOrphan {
                            placement: *placement_id,
                        });
                    }
                    Some(&(1, placement)) => placement,
                    Some(_) => return Err(ModelError::duplicate_entity_id(*placement_id)),
                };
                group.validate_shape(&self.clip_pool, &placement)?;
                let active_clip = some_or_return!(
                    group.active_clip(),
                    Err(ModelError::TakeGroupEmpty {
                        placement: *placement_id,
                    })
                );
                if placement.clip_id != active_clip {
                    return Err(ModelError::TakeGroupActiveMismatch {
                        placement: *placement_id,
                        placement_clip: placement.clip_id,
                        take_clip: active_clip,
                    });
                }
            }
        }

        if let Some(path) = self.folder_cycle_path() {
            return Err(ModelError::FolderCycle { path });
        }

        if !self.track_order.is_empty() {
            let mut seen = std::collections::BTreeSet::new();
            for id in &self.track_order {
                if !seen.insert(*id) {
                    return Err(ModelError::duplicate_entity_id(*id));
                }
                if !self.tracks.contains_key(id) {
                    return Err(ModelError::track_not_found(*id));
                }
            }
        }

        for (key, entry) in &self.clip_pool {
            if *key != entry.id {
                return Err(ModelError::entity_key_mismatch(*key, entry.id));
            }
            entry.content.validate()?;
        }

        for (key, section) in &self.sections {
            if *key != section.id {
                return Err(ModelError::entity_key_mismatch(*key, section.id));
            }
            section.validate()?;
        }

        for (key, scene) in &self.scenes {
            if *key != scene.id {
                return Err(ModelError::entity_key_mismatch(*key, scene.id));
            }
            scene.validate()?;
            for (track_id, placement_id) in &scene.slots {
                let track = some_or_return!(
                    self.tracks.get(track_id),
                    Err(ModelError::track_not_found(*track_id))
                );
                let Some(placement) = track.clips.get(placement_id) else {
                    if self
                        .tracks
                        .values()
                        .any(|other| other.clips.contains_key(placement_id))
                    {
                        return Err(ModelError::SceneSlotTrackMismatch {
                            scene: *key,
                            track: *track_id,
                            placement: *placement_id,
                        });
                    }
                    return Err(ModelError::clip_placement_not_found(*placement_id));
                };
                if !self.clip_pool.contains_key(&placement.clip_id) {
                    return Err(ModelError::clip_not_found(placement.clip_id));
                }
            }
        }

        for (key, asset) in &self.assets {
            if *key != asset.hash {
                return Err(ModelError::AssetKeyMismatch {
                    key: key.clone(),
                    embedded: asset.hash.clone(),
                });
            }
        }

        self.routing_graph.validate()?;

        // 幻影端点加载即响亮拒绝、端点种类矩阵照常判：与
        // `Op::ConnectRouting` 共用一处定义（T-FIX-2020130）。
        for edge in self.routing_graph.edges.values() {
            edge.validate_endpoints(&self.tracks)?;
        }

        if self.tracks.is_empty() {
            if let Some(node) = self.routing_graph.nodes.first() {
                return Err(ModelError::routing_node_not_found(*node));
            }
        } else if !self.routing_graph.nodes.contains(&self.master_bus_track_id) {
            return Err(ModelError::routing_node_not_found(self.master_bus_track_id));
        }
        Ok(())
    }

    /// 全工程实体身份唯一：轨/片段/音符/摆放/设备/自动化点/段落/场景/标记/路由边/路由节点
    /// 不得互相碰撞（路由节点允许与音轨同 id，因为它就是轨道路由图中的引用）。
    fn validate_unique_entity_ids(&self) -> Result<(), ModelError> {
        const KIND_OTHER: u8 = 0;
        const KIND_TRACK: u8 = 1;
        const KIND_ROUTING_NODE: u8 = 2;

        let mut capacity = 1 + self.tracks.len() + self.clip_pool.len() + self.sections.len();
        capacity += self.scenes.len() + self.markers.len() + self.routing_graph.edges.len();
        capacity += self.routing_graph.nodes.len();
        let mut seen: Vec<(EntityId, u8)> = Vec::with_capacity(capacity);

        if !self.id.is_nil() {
            seen.push((self.id, KIND_OTHER));
        }
        for track in self.tracks.values() {
            seen.push((track.id, KIND_TRACK));
            for device in &track.devices {
                seen.push((device.id, KIND_OTHER));
            }
            for chain in &track.lane_chains {
                for device in &chain.devices {
                    seen.push((device.id, KIND_OTHER));
                }
            }
            for placement in track.clips.values() {
                seen.push((placement.id, KIND_OTHER));
            }
            for lane in track.automation_lanes.values() {
                for point in lane.points.values() {
                    seen.push((point.id, KIND_OTHER));
                }
            }
        }
        for entry in self.clip_pool.values() {
            seen.push((entry.id, KIND_OTHER));
            if let ClipContent::Midi { notes } = &entry.content {
                seen.reserve(notes.len());
                for note in notes.values() {
                    seen.push((note.id, KIND_OTHER));
                }
            }
        }
        for section in self.sections.values() {
            seen.push((section.id, KIND_OTHER));
        }
        for scene in self.scenes.values() {
            seen.push((scene.id, KIND_OTHER));
        }
        for marker in &self.markers {
            seen.push((marker.id, KIND_OTHER));
        }
        for edge in self.routing_graph.edges.values() {
            seen.push((edge.id, KIND_OTHER));
        }
        for &node in &self.routing_graph.nodes {
            seen.push((node, KIND_ROUTING_NODE));
        }

        seen.sort_unstable_by_key(|&(id, kind)| (id, kind));
        let mut i = 0usize;
        while i + 1 < seen.len() {
            let (id_a, kind_a) = seen[i];
            let (id_b, kind_b) = seen[i + 1];
            if id_a == id_b {
                let compatible = (kind_a == KIND_TRACK && kind_b == KIND_ROUTING_NODE)
                    || (kind_a == KIND_ROUTING_NODE && kind_b == KIND_TRACK);
                if !compatible {
                    return Err(ModelError::duplicate_entity_id(id_a));
                }
                if i + 2 < seen.len() && seen[i + 2].0 == id_a {
                    return Err(ModelError::duplicate_entity_id(id_a));
                }
            }
            i += 1;
        }
        Ok(())
    }

    /// 找一条 `folder_id` 父链环（闭合路径，首尾同一轨道）。
    fn folder_cycle_path(&self) -> Option<Vec<EntityId>> {
        if !self.tracks.values().any(|track| track.folder_id.is_some()) {
            return None;
        }
        let parents: BTreeMap<EntityId, Option<EntityId>> = self
            .tracks
            .iter()
            .map(|(id, track)| (*id, track.folder_id))
            .collect();
        Self::cycle_in_parent_map(&parents)
    }

    /// 在**尚未落盘**的新增轨道上做同一个判环（`Op::AddTrack` 的前置条件）。
    pub(crate) fn folder_cycle_path_with_track(
        &self,
        candidate: &TrackV3,
    ) -> Option<Vec<EntityId>> {
        let mut parents: BTreeMap<EntityId, Option<EntityId>> = self
            .tracks
            .iter()
            .map(|(id, track)| (*id, track.folder_id))
            .collect();
        parents.insert(candidate.id, candidate.folder_id);
        Self::cycle_in_parent_map(&parents)
    }

    /// `id → folder_id` 单出边图上找闭合环；`None` 表示森林。
    fn cycle_in_parent_map(
        parents: &BTreeMap<EntityId, Option<EntityId>>,
    ) -> Option<Vec<EntityId>> {
        let mut done: BTreeSet<EntityId> = BTreeSet::new();
        for start in parents.keys() {
            if done.contains(start) {
                continue;
            }
            let mut path: Vec<EntityId> = Vec::new();
            let mut positions: BTreeMap<EntityId, usize> = BTreeMap::new();
            let mut current = Some(*start);
            while let Some(id) = current {
                if let Some(&cycle_start) = positions.get(&id) {
                    let mut cycle = path[cycle_start..].to_vec();
                    cycle.push(id);
                    return Some(cycle);
                }
                if done.contains(&id) {
                    break;
                }
                positions.insert(id, path.len());
                path.push(id);
                current = parents.get(&id).copied().flatten();
            }
            done.extend(path);
        }
        None
    }

    /// 工程采样率的唯一读取入口（顶层没有冗余副本）[MODEL-AST-002]。
    #[must_use]
    pub const fn sample_rate(&self) -> SampleRate {
        self.audio_config.sample_rate
    }

    /// 追加音轨；身份重复即拒绝。
    pub fn insert_track(&mut self, track: TrackV3) -> Result<(), ModelError> {
        self.insert_track_at(track, None)
    }

    /// 插入音轨，并可选地将其放入指定显示顺序下标（`0..=当前显示轨数`）。
    pub fn insert_track_at(
        &mut self,
        track: TrackV3,
        index: Option<usize>,
    ) -> Result<(), ModelError> {
        track.validate()?;
        if self.tracks.contains_key(&track.id) {
            return Err(ModelError::duplicate_entity_id(track.id));
        }
        let track_id = track.id;
        if let Some(idx) = index {
            if track_id != self.master_bus_track_id {
                let mut order = self.display_track_ids();
                let at = idx.min(order.len());
                order.insert(at, track_id);
                self.track_order = order;
            }
        } else if !self.track_order.is_empty() && track_id != self.master_bus_track_id {
            self.track_order.push(track_id);
        }
        self.tracks.insert(track_id, track);
        self.normalize_track_order();
        Ok(())
    }

    /// 删除一条音轨前，供 [`crate::ops::Op::RemoveTrack`] 存进撤销载荷的
    #[must_use]
    pub fn routing_removal_snapshot(&self, id: &EntityId) -> (bool, Vec<RoutingEdge>) {
        let node = self.routing_graph.nodes.contains(id);
        let edges = self
            .routing_graph
            .edges
            .values()
            .filter(|edge| edge.source_node == *id || edge.destination_node == *id)
            .copied()
            .collect();
        (node, edges)
    }

    /// 直接子轨身份（`folder_id` 指向 `id`），按身份排序，供删除载荷与界面共用。
    #[must_use]
    pub fn child_track_ids(&self, id: &EntityId) -> Vec<EntityId> {
        self.tracks
            .values()
            .filter(|track| track.folder_id == Some(*id))
            .map(|track| track.id)
            .collect()
    }

    /// 一条音轨上全部摆放的 cue 身份（摆放 id ⇒ cue），供删除类 op 存进
    /// 撤销载荷：删摆放/删轨/合并摆放时同事务清理 cue，撤销时凭此还原，
    /// 绝不留下指向已删摆放的孤儿 cue（T-FIX-2020435）。
    #[must_use]
    pub fn placement_cues_on_track(&self, track_id: &EntityId) -> BTreeMap<EntityId, PlacementCue> {
        let Some(track) = self.tracks.get(track_id) else {
            return BTreeMap::new();
        };
        track
            .clips
            .keys()
            .filter_map(|placement_id| {
                self.placement_cues
                    .get(placement_id)
                    .map(|cue| (*placement_id, cue.clone()))
            })
            .collect()
    }

    /// 删除 `track_id` 时会悬空的**存活轨** SendGain 自动化泳道：目标边
    /// 端点命中被删轨、泳道却挂在别的轨上。供删除类 op 存进撤销载荷
    /// （`Op::RemoveTrack::previous_send_gain_lanes`）：删轨同事务级联
    /// 删除、撤销凭此还原，绝不留下指向已删边的悬空泳道
    /// （ISS-MYA7PGBE-165754）。按目标排序，确定性。
    #[must_use]
    pub fn send_gain_lanes_orphaned_by_track_removal(
        &self,
        track_id: &EntityId,
    ) -> Vec<AutomationLane> {
        let incident: std::collections::BTreeSet<EntityId> = self
            .routing_graph
            .edges
            .values()
            .filter(|edge| edge.source_node == *track_id || edge.destination_node == *track_id)
            .map(|edge| edge.id)
            .collect();
        let mut lanes: Vec<AutomationLane> = self
            .tracks
            .iter()
            .filter(|(id, _)| *id != track_id)
            .flat_map(|(_, track)| track.automation_lanes.values())
            .filter(|lane| {
                matches!(
                    lane.target,
                    AutomationTarget::SendGain { edge_id, .. } if incident.contains(&edge_id)
                )
            })
            .cloned()
            .collect();
        lanes.sort_by_key(|lane| lane.target);
        lanes
    }

    /// 指向不存在摆放的孤儿 cue 身份（升序）：旧工程或绕过删除 op 的路径
    /// 留下的死条目。装载时响亮披露并清理，导出时进 warnings 明细。
    #[must_use]
    pub fn orphan_placement_cue_ids(&self) -> Vec<EntityId> {
        self.placement_cues
            .keys()
            .filter(|placement_id| {
                !self
                    .tracks
                    .values()
                    .any(|track| track.clips.contains_key(placement_id))
            })
            .copied()
            .collect()
    }

    /// 工程内重复的现存 placement cue 编号分组（按归一化键升序，组内
    /// placementId 升序）。MCP 写入校验、装载披露与 cue 表导出 warning
    /// 共用同一判定（[`PlacementCue::number_uniqueness_key`]）；
    /// 空/纯空白编号不参与，孤儿 cue 不在此列（由孤儿清理单独披露）。
    #[must_use]
    pub fn duplicate_placement_cue_number_groups(&self) -> Vec<DuplicatePlacementCueNumberGroup> {
        let live: BTreeSet<EntityId> = self
            .tracks
            .values()
            .flat_map(|track| track.clips.keys().copied())
            .collect();
        let mut groups: BTreeMap<String, Vec<EntityId>> = BTreeMap::new();
        for (placement_id, cue) in &self.placement_cues {
            if !live.contains(placement_id) {
                continue;
            }
            if let Some(key) = PlacementCue::number_uniqueness_key(&cue.number) {
                groups.entry(key).or_default().push(*placement_id);
            }
        }
        groups
            .into_iter()
            .filter(|(_, placement_ids)| placement_ids.len() > 1)
            .map(
                |(number_key, placement_ids)| DuplicatePlacementCueNumberGroup {
                    number_key,
                    placement_ids,
                },
            )
            .collect()
    }

    /// 若把 `placement_id` 的 cue 编号写成 `number` 会与工程内其它**现存**
    /// placement 的 cue 撞号，返回冲突摆放及其当前 cue；自身原编号放行，
    /// 空/纯空白编号不参与唯一性。
    #[must_use]
    pub fn conflicting_placement_cue_number(
        &self,
        placement_id: EntityId,
        number: &str,
    ) -> Option<(EntityId, &PlacementCue)> {
        let key = PlacementCue::number_uniqueness_key(number)?;
        self.placement_cues.iter().find_map(|(other_id, cue)| {
            if *other_id == placement_id
                || PlacementCue::number_uniqueness_key(&cue.number).as_deref() != Some(&key)
            {
                return None;
            }
            self.tracks
                .values()
                .any(|track| track.clips.contains_key(other_id))
                .then_some((*other_id, cue))
        })
    }

    /// 移除音轨并返回它（撤销需要 `previous_track` 与可选 `previous_index` 载荷）。
    ///
    /// T-FIX-2017657（审计 465 M-1）：被删轨若是文件夹父轨，其直接子轨改挂
    /// 被删轨自己的父级（祖父级；无祖父级则升为根轨），绝不留下悬空
    /// `folder_id`。子轨清单由调用方经 `Op::RemoveTrack` 载荷携带，撤销时
    /// 同批还原（见 `ops.rs`）。
    pub fn remove_track(&mut self, id: &EntityId) -> Result<TrackV3, ModelError> {
        if !self.tracks.contains_key(id) {
            return Err(ModelError::track_not_found(*id));
        }
        self.track_order.retain(|candidate| candidate != id);
        let removed = self.tracks.remove(id).expect("刚才已确认音轨存在");
        for track in self.tracks.values_mut() {
            if track.folder_id == Some(*id) {
                track.folder_id = removed.folder_id;
            }
        }
        // ISS-MYA7PGBE-165754：端点命中被删轨的边随轨消失，存活轨上指向
        // 这些边的 SendGain 泳道必须同事务级联删除，不得悬空持久化。
        let incident_edges: std::collections::BTreeSet<EntityId> = self
            .routing_graph
            .edges
            .values()
            .filter(|edge| edge.source_node == *id || edge.destination_node == *id)
            .map(|edge| edge.id)
            .collect();
        self.routing_graph
            .edges
            .retain(|_, edge| edge.source_node != *id && edge.destination_node != *id);
        for track in self.tracks.values_mut() {
            track.automation_lanes.retain(|target, _| {
                !matches!(
                    target,
                    AutomationTarget::SendGain { edge_id, .. }
                        if incident_edges.contains(edge_id)
                )
            });
        }
        self.routing_graph.nodes.retain(|node| node != id);
        for scene in self.scenes.values_mut() {
            scene.slots.remove(id);
        }
        self.normalize_track_order();
        Ok(removed)
    }

    /// 非主总线轨道的**显示顺序**（身份列表）。
    #[must_use]
    pub fn display_track_ids(&self) -> Vec<EntityId> {
        if self.track_order.is_empty() {
            return self
                .tracks
                .values()
                .filter(|track| track.id != self.master_bus_track_id)
                .map(|track| track.id)
                .collect();
        }
        // Sort-merge instead of BTreeSet + per-id map lookups: this runs
        // once per MoveTrack precondition, so a 512-op reorder batch was
        // quadratic in BTree operations (T-FIX-2020344). Semantics are
        // unchanged: explicit order first (master/unknown/duplicate ids
        // dropped), then any missing tracks in identity order.
        let mut sorted = self.track_order.clone();
        sorted.sort_unstable();
        sorted.dedup();
        let mut valid: Vec<EntityId> = Vec::with_capacity(sorted.len());
        let mut keys = self.tracks.keys().peekable();
        for id in sorted {
            while keys.peek().is_some_and(|key| **key < id) {
                keys.next();
            }
            if keys.peek().is_some_and(|key| **key == id) && id != self.master_bus_track_id {
                valid.push(id);
            }
        }
        let mut emitted = vec![false; valid.len()];
        let mut ordered: Vec<EntityId> = Vec::with_capacity(self.tracks.len());
        for &id in &self.track_order {
            if let Ok(slot) = valid.binary_search(&id)
                && !emitted[slot]
            {
                emitted[slot] = true;
                ordered.push(id);
            }
        }
        for &id in self.tracks.keys() {
            if id != self.master_bus_track_id && valid.binary_search(&id).is_err() {
                ordered.push(id);
            }
        }
        ordered
    }

    /// 把一轨移到显示顺序的 `new_index` 处（`0..显示轨数`）。
    pub fn move_track(&mut self, track_id: &EntityId, new_index: usize) {
        if self.track_order.is_empty() || !self.track_order.contains(track_id) {
            self.track_order = self.display_track_ids();
        }
        if let Some(position) = self.track_order.iter().position(|id| id == track_id) {
            self.track_order.remove(position);
            let at = new_index.min(self.track_order.len());
            self.track_order.insert(at, *track_id);
        }
        self.normalize_track_order();
    }

    /// 规范化 `track_order`：若显式顺序与默认身份升序逐位相同（或为空），清回空表。
    /// Sets the explicit display order and normalizes it (batch move
    /// fast path in ops.rs).
    pub(crate) fn set_track_order(&mut self, order: Vec<EntityId>) {
        self.track_order = order;
        self.normalize_track_order();
    }

    fn normalize_track_order(&mut self) {
        if self.track_order.is_empty() {
            return;
        }
        // Iterator comparison with early exit, no allocation: runs once
        // per move_track (T-FIX-2020344).
        let is_default = self
            .tracks
            .values()
            .filter(|track| track.id != self.master_bus_track_id)
            .map(|track| track.id)
            .eq(self.track_order.iter().copied());
        if is_default {
            self.track_order.clear();
        }
    }

    /// 只读访问音轨。
    pub fn track(&self, id: &EntityId) -> Result<&TrackV3, ModelError> {
        self.tracks.get(id).ok_or(ModelError::track_not_found(*id))
    }

    /// 文件夹父级校验的唯一定义（T-FIX-2020131）：父级须存在且为
    /// MIDI/音频轨；主总线与辅助返回当父级响亮拒绝。`Op` 挂父级与
    /// 工程加载校验共用，避免两处拒绝逻辑漂移。
    pub fn validate_folder_parent(&self, parent: EntityId) -> Result<(), ModelError> {
        let parent_track = self.track(&parent)?;
        if matches!(parent_track.kind, TrackKind::Master | TrackKind::AuxReturn) {
            return Err(ModelError::FolderParentKindInvalid {
                parent,
                kind: parent_track.kind,
            });
        }
        Ok(())
    }

    /// 可变访问音轨。
    pub fn track_mut(&mut self, id: &EntityId) -> Result<&mut TrackV3, ModelError> {
        self.tracks
            .get_mut(id)
            .ok_or(ModelError::track_not_found(*id))
    }

    /// 追加片段池条目；身份重复即拒绝。
    pub fn insert_clip(&mut self, entry: ClipPoolEntry) -> Result<(), ModelError> {
        entry.content.validate()?;
        if self.clip_pool.contains_key(&entry.id) {
            return Err(ModelError::duplicate_entity_id(entry.id));
        }
        self.clip_pool.insert(entry.id, entry);
        Ok(())
    }

    /// 移除片段池条目并返回它。
    pub fn remove_clip(&mut self, id: &EntityId) -> Result<ClipPoolEntry, ModelError> {
        let removed = self
            .clip_pool
            .remove(id)
            .ok_or(ModelError::clip_not_found(*id))?;
        for scene in self.scenes.values_mut() {
            scene.slots.retain(|track_id, placement_id| {
                self.tracks
                    .get(track_id)
                    .and_then(|track| track.clips.get(placement_id))
                    .is_none_or(|placement| placement.clip_id != *id)
            });
        }
        Ok(removed)
    }

    /// 可变访问片段池条目。
    pub fn clip_mut(&mut self, id: &EntityId) -> Result<&mut ClipPoolEntry, ModelError> {
        self.clip_pool
            .get_mut(id)
            .ok_or(ModelError::clip_not_found(*id))
    }

    /// 在指定片段中插入音符；`clip_id` 必须存在且必须是 MIDI 片段。
    pub fn insert_note(&mut self, clip_id: &EntityId, note: MidiNote) -> Result<(), ModelError> {
        note.validate()?;
        let entry = self.clip_mut(clip_id)?;
        let notes = entry
            .content
            .notes_mut()
            .ok_or(ModelError::clip_content_kind_mismatch(*clip_id))?;
        if notes.contains_key(&note.id) {
            return Err(ModelError::duplicate_entity_id(note.id));
        }
        notes.insert(note.id, note);
        Ok(())
    }

    /// 移除片段中的音符并返回它（撤销需要 `previous_note` 载荷）。
    pub fn remove_note(
        &mut self,
        clip_id: &EntityId,
        note_id: &EntityId,
    ) -> Result<MidiNote, ModelError> {
        let entry = self.clip_mut(clip_id)?;
        let notes = entry
            .content
            .notes_mut()
            .ok_or(ModelError::clip_content_kind_mismatch(*clip_id))?;
        notes
            .remove(note_id)
            .ok_or(ModelError::note_not_found(*note_id))
    }

    /// 可变访问片段中的音符。
    pub fn note_mut(
        &mut self,
        clip_id: &EntityId,
        note_id: &EntityId,
    ) -> Result<&mut MidiNote, ModelError> {
        let entry = self.clip_mut(clip_id)?;
        let notes = entry
            .content
            .notes_mut()
            .ok_or(ModelError::clip_content_kind_mismatch(*clip_id))?;
        notes
            .get_mut(note_id)
            .ok_or(ModelError::note_not_found(*note_id))
    }

    /// 只读访问片段中的音符。
    pub fn note(&self, clip_id: &EntityId, note_id: &EntityId) -> Result<&MidiNote, ModelError> {
        let entry = self
            .clip_pool
            .get(clip_id)
            .ok_or(ModelError::clip_not_found(*clip_id))?;
        let notes = entry
            .content
            .notes()
            .ok_or(ModelError::clip_content_kind_mismatch(*clip_id))?;
        notes
            .get(note_id)
            .ok_or(ModelError::note_not_found(*note_id))
    }
}

#[cfg(test)]
mod transport_config_validation_tests {
    //! 走带配置的**结构判据**（T-FIX-2016956）：预备小节数越界一律拒绝，不夹取。
    use super::{MAX_COUNT_IN_BARS, TransportConfig, YebanProjectV1};
    use crate::ModelError;
    use crate::ops::Op;

    fn with_count_in(count_in_bars: u8) -> TransportConfig {
        TransportConfig {
            count_in_bars,
            ..TransportConfig::default()
        }
    }

    #[test]
    fn transport_config_accepts_the_whole_documented_domain() {
        for count_in_bars in 0..=MAX_COUNT_IN_BARS {
            assert!(
                with_count_in(count_in_bars).validate().is_ok(),
                "{count_in_bars} 在 0..={MAX_COUNT_IN_BARS} 内必须合法"
            );
        }
    }

    #[test]
    fn transport_config_rejects_count_in_bars_above_max() {
        let error = with_count_in(MAX_COUNT_IN_BARS + 1)
            .validate()
            .expect_err("越界必须拒绝");
        assert!(
            matches!(
                error,
                ModelError::CountInBarsOutOfRange { value } if value == MAX_COUNT_IN_BARS + 1
            ),
            "实际错误: {error:?}"
        );
    }

    #[test]
    fn project_validate_rejects_out_of_range_count_in_bars() {
        let mut project = YebanProjectV1::default();
        project.transport.count_in_bars = 255;
        let error = project.validate().expect_err("255 必须在工程校验处被拒");
        assert!(
            matches!(error, ModelError::CountInBarsOutOfRange { value: 255 }),
            "实际错误: {error:?}"
        );
    }

    #[test]
    fn op_precondition_rejects_out_of_range_count_in_bars() {
        let project = YebanProjectV1::default();
        let op = Op::SetTransportConfig {
            old_config: project.transport,
            new_config: with_count_in(3),
        };
        let error = op.precondition(&project).expect_err("op 层也必须拒收 3");
        assert!(
            matches!(error, ModelError::CountInBarsOutOfRange { value: 3 }),
            "实际错误: {error:?}"
        );
    }

    #[test]
    fn op_precondition_accepts_in_range_count_in_bars() {
        let project = YebanProjectV1::default();
        for count_in_bars in 0..=MAX_COUNT_IN_BARS {
            let op = Op::SetTransportConfig {
                old_config: project.transport,
                new_config: with_count_in(count_in_bars),
            };
            assert!(
                op.precondition(&project).is_ok(),
                "{count_in_bars} 必须通过"
            );
        }
    }

    #[test]
    fn bounds_reject_unbounded_latency_ticks_and_note_text() {
        use super::{
            ClipPlacement, DeviceDefinition, MAX_DEVICE_LATENCY_SAMPLES, MAX_NOTE_SYLLABLE_BYTES,
            TimeSignature,
        };
        use crate::{EntityId, MidiNote};

        let dev = DeviceDefinition {
            latency_samples: u32::MAX,
            ..DeviceDefinition::default()
        };
        assert!(matches!(
            dev.validate(),
            Err(ModelError::DeviceLatencyOutOfRange { .. })
        ));
        let ok_dev = DeviceDefinition {
            latency_samples: MAX_DEVICE_LATENCY_SAMPLES,
            ..DeviceDefinition::default()
        };
        assert!(ok_dev.validate().is_ok());

        let bad_placement = ClipPlacement {
            start_tick: 1_000_000_000_000,
            duration_ticks: 960,
            ..ClipPlacement::default()
        };
        assert!(matches!(
            bad_placement.validate(),
            Err(ModelError::TimelineTickOutOfRange { .. })
        ));

        let mut bad_tempo = YebanProjectV1::default();
        bad_tempo.tempo_map.insert(1_000_000_000_000, 120.0);
        assert!(matches!(
            bad_tempo.validate(),
            Err(ModelError::TimelineTickOutOfRange { .. })
        ));

        let mut bad_ts = YebanProjectV1::default();
        bad_ts
            .time_signature_map
            .insert(1_000_000_000_000, TimeSignature::default());
        assert!(matches!(
            bad_ts.validate(),
            Err(ModelError::TimelineTickOutOfRange { .. })
        ));

        let bad_note = MidiNote {
            syllable: Some("a".repeat(MAX_NOTE_SYLLABLE_BYTES + 1)),
            ..MidiNote::new(EntityId::new(), 0, 60, 960)
        };
        assert!(matches!(
            bad_note.validate(),
            Err(ModelError::NoteTextTooLong { .. })
        ));
    }

    #[test]
    fn section_ticks_are_capped_like_other_timeline_entities() {
        use super::{MAX_TIMELINE_TICK, SectionV3};
        use crate::{EntityId, Op};

        let at_cap = SectionV3 {
            id: EntityId::new(),
            name: "Whole".to_owned(),
            start_tick: 0,
            end_tick: MAX_TIMELINE_TICK,
            color: None,
        };
        at_cap.validate().expect("section ending at cap is valid");

        let mut over_end = at_cap.clone();
        over_end.end_tick = MAX_TIMELINE_TICK + 1;
        assert!(matches!(
            over_end.validate(),
            Err(ModelError::TimelineTickOutOfRange {
                field: "section.end_tick",
                value,
                max,
            }) if value == MAX_TIMELINE_TICK + 1 && max == MAX_TIMELINE_TICK
        ));

        let over_start = SectionV3 {
            id: EntityId::new(),
            name: "Late".to_owned(),
            start_tick: MAX_TIMELINE_TICK + 1,
            end_tick: MAX_TIMELINE_TICK + 2,
            color: None,
        };
        assert!(matches!(
            over_start.validate(),
            Err(ModelError::TimelineTickOutOfRange {
                field: "section.start_tick",
                value,
                max,
            }) if value == MAX_TIMELINE_TICK + 1 && max == MAX_TIMELINE_TICK
        ));

        let mut project = YebanProjectV1::default();
        project.sections.insert(over_end.id, over_end.clone());
        assert!(matches!(
            project.validate(),
            Err(ModelError::TimelineTickOutOfRange {
                field: "section.end_tick",
                ..
            })
        ));

        project.sections.clear();
        let op = Op::SetSection {
            section_id: over_end.id,
            old_section: None,
            new_section: over_end,
        };
        let error = op
            .precondition(&project)
            .expect_err("op precondition must reject over-cap section");
        assert!(matches!(
            error,
            ModelError::TimelineTickOutOfRange {
                field: "section.end_tick",
                ..
            }
        ));
        assert!(project.sections.is_empty());
    }

    #[test]
    fn folder_mute_and_solo_cascade_to_child_tracks() {
        use crate::{EntityId, TrackKind, TrackV3};
        let mut project = YebanProjectV1::default();
        let master = project.master_bus_track_id;
        let folder_id = EntityId::new();
        let child_id = EntityId::new();
        let other_id = EntityId::new();
        project.tracks.insert(
            folder_id,
            TrackV3 {
                id: folder_id,
                name: "Drums".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
        project.tracks.insert(
            child_id,
            TrackV3 {
                id: child_id,
                name: "Kick".to_owned(),
                kind: TrackKind::Midi,
                folder_id: Some(folder_id),
                ..TrackV3::default()
            },
        );
        project.tracks.insert(
            other_id,
            TrackV3 {
                id: other_id,
                name: "Bass".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
        assert!(project.track_is_audible(child_id));
        assert!(project.track_is_audible(other_id));
        assert!(project.track_is_audible(master));

        // Muting folder silences child, not unrelated track
        project.tracks.get_mut(&folder_id).unwrap().mute = true;
        assert!(project.track_effective_mute(child_id));
        assert!(!project.track_is_audible(child_id));
        assert!(project.track_is_audible(other_id));

        // Unmuting and soloing folder keeps child audible and excludes unrelated track
        project.tracks.get_mut(&folder_id).unwrap().mute = false;
        project.tracks.get_mut(&folder_id).unwrap().solo = true;
        assert!(project.track_effective_solo(child_id));
        assert!(project.track_is_audible(child_id));
        assert!(!project.track_is_audible(other_id));
    }
}

#[cfg(test)]
mod entity_id_uniqueness_tests {
    use super::*;

    #[test]
    fn project_validation_rejects_cross_namespace_id_collision() {
        let mut project = YebanProjectV1::default();
        let shared = EntityId::new();
        project
            .insert_track(TrackV3 {
                id: shared,
                name: "Shared".to_owned(),
                ..TrackV3::default()
            })
            .expect("add track");
        project
            .insert_clip(ClipPoolEntry {
                id: shared,
                name: "Shared clip".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            })
            .expect("add clip");
        let error = project.validate().expect_err("collision must be rejected");
        assert!(matches!(error, ModelError::DuplicateEntityId { id } if id == shared));
    }
}
