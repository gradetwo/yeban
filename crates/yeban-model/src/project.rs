//! 顶层工程文档 `YebanProjectV1` 与持久化 AST [MODEL-AST-002/003/004, MODEL-ISO-001]。
//!
//! 本模块是夜半工程文件 `.yeban` 内 `project.json` 的**唯一权威定义**：
//!
//! - [`YebanProjectV1`] — 持久化文档层（`MODEL-ISO-001` 的第一层）。
//!   挥发性运行态（播放头、isPlaying、插件 PID）与本机配置（声卡端口绑定、
//!   外部编辑器路径、云端 Token）**严禁**出现在这里。
//! - [`RoutingGraph`] — 唯一声学路由真理源 [MODEL-AST-004]。
//! - [`YebanProjectV1::check_readable`] — `schema_version` / `min_reader_version`
//!   双重版本门 [ROAD-M1-001, RSK-16]。
//!
//! ## 与 `schemas/project.schema.json` 的契约
//!
//! 机器契约文件 `schemas/project.schema.json` 是跨实现（Rust serde ↔ Python jsonschema）
//! 的对账口径。本模块按它落地以下不可协商的形状：
//!
//! 1. 顶层必填键 `schema_version` / `min_reader_version` / `writer_version` / `id` /
//!    `title` / `bpm` / `time_signature` / `audio_config` / `tracks` / `clip_pool` /
//!    `routing_graph` 全部存在；
//! 2. **顶层没有冗余 `sample_rate`** —— 采样率的唯一来源是 `audio_config.sample_rate`
//!    [MODEL-AST-002]；同理 `pan_law` 只存在于 `audio_config` 内，不再另设顶层副本；
//! 3. `id` 是 26 字符 Crockford Base32 ULID（由 [`EntityId`] 的类型不变量保证）；
//! 4. 数值范围：`bpm` ∈ 20.0..=999.0、`pan` ∈ -1.0..=1.0、
//!    `time_signature.numerator` ∈ 1..=32、`time_signature.denominator` ∈ {1,2,4,8,16,32}、
//!    `sample_rate` / `block_size` / `bit_depth` / `pan_law` 取规范枚举；
//! 5. `tracks` / `clip_pool` 是 JSON **对象**（即 `BTreeMap`，键序确定）
//!    [MODEL-AST-003]；`routing_graph.edges` 是 JSON **数组**（契约要求），
//!    内存中仍是 `BTreeMap`，序列化时按键升序展开为数组（见 [`RoutingGraph`]）。
//!
//! ### 契约冲突的裁决（已闭合）
//!
//! 本模块第一版实测出唯一的契约分歧：`schemas/project.schema.json` 曾把
//! `writer_version` 声明为 `integer`，而架构 §2.2 与 ADR-0001 D3 裁决它是
//! **应用语义版本字符串**。裁决结果是契约改为 `type: string` + semver `pattern`
//! （ADR-0001 **D11**），因此现在实现与契约**零分歧**。
//!
//! 这条"零分歧"不是靠人盯：`implementation_matches_the_schema_type_table_exactly`
//! **直接读真实的 `schemas/project.schema.json`**（`schema_top_level_types()`），
//! 逐键比较 serde 实际输出的 JSON 类型。手抄一份"契约类型表"曾经让第二份事实源
//! 在契约修好后变成谎言 —— 现在只剩一个事实源。
//! 冲突的实测留痕见 `docs/ledger/model-core-provenance.md`。
//!
//! ## 反序列化的宽容度（ADR-0001 D43 第 2 条）
//!
//! 本模块**不再**为了"旧文件还能读"而宽容。`#[serde(default)]` 只允许出现在两类位置：
//!
//! 1. `Option<T>` —— `None` 是模型自己定义的一等状态（"派生自目标"/"未标注"/"单位增益"…），
//!    这是**语义**而非兼容；
//! 2. 自由文本注记（`description` / `author`）与注记列表（`tags`）—— 空串/空集就是
//!    "没有注记"的确定编码，不参与工程语义。
//!
//! 其余字段一律**必需**：缺键 ⇒ `serde` 的 `missing field` 错误（响亮失败）。
//! 配套约束：必需字段**不得**同时 `skip_serializing_if` 到默认值上，否则本写入器产出的
//! 文档（省略了默认值）会被本读取器拒绝 —— **宽容读与省略写必须成对取消**。
//! 逐项复审表见 `docs/ledger/model-no-compat-notes.md`。

use std::collections::{BTreeMap, BTreeSet};

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::ModelError;
use crate::ids::{AssetHash, EntityId};
use crate::music::{CurveType, MidiNote};

/// 本写入器产出的文档 schema 版本 [ADR-0001 D3]。
///
/// 规范 §2.2 的代码注释写"固定为 3"，那是 Groove v3 编号体系被重基为
/// `v0.0.1` 起步 / `v1.0.0` 首发之前的遗留数字；ADR-0001 D3 裁决首个稳定
/// 文档 schema 版本为 `1`，且历史上从未发布过 `schema_version = 2|3` 的文档。
pub const SCHEMA_VERSION: u32 = 1;

/// 本文档格式要求的最低读取器版本。
pub const MIN_READER_VERSION: u32 = 1;

/// 本读取器自身实现的 schema 版本（版本门的比较基准）。
pub const READER_SCHEMA_VERSION: u32 = 1;

/// 本读取器接受的最低 `schema_version`（ISS-MX332R4W-B04D64）：
/// 0 与伪造的旧版本不得进入完整反序列化。
pub const MIN_SCHEMA_VERSION: u32 = 1;

/// 写入程序版本标记：workspace 语义版本 + **本次构建**的 build metadata。
///
/// 形如 `0.0.1+g<12 位提交短 SHA>`（`build.rs` 注入 `YEBAN_BUILD_VERSION`）。
/// 只有包版本时所有构建写出的工程字节完全一样，无法诊断“这份工程由哪个版本写入”；
/// 构建标识让同一秒内的不同构建也能区分（T-FIX-2002211）。
/// 直接 `rustc` 编译探针没有 build script 时回退到包版本（schema 仍合法）。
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
    ///
    /// # Errors
    ///
    /// 分子越界 → [`ModelError::TimeSignatureNumeratorOutOfRange`]；
    /// 分母不在允许集合 → [`ModelError::TimeSignatureDenominatorUnsupported`]。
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
    ///
    /// # Errors
    ///
    /// 升降号数量越界 → [`ModelError::KeySignatureSharpsFlatsOutOfRange`]。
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
///
/// 唯一来源是 `audio_config.pan_law`，顶层不再另设副本。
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

/// 采样率 [MODEL-AST-002]（规范枚举 `{44100,48000,88200,96000,192000}`）。
///
/// 手写 `Serialize`/`Deserialize`：JSON 契约要求该字段是**整数**，
/// 而派生的枚举序列化会写成字符串，两者不兼容。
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
            Self::Hz44100 => 44_100,
            Self::Hz48000 => 48_000,
            Self::Hz88200 => 88_200,
            Self::Hz96000 => 96_000,
            Self::Hz192000 => 192_000,
        }
    }

    /// 从 Hz 解析，拒绝规范枚举之外的取值。
    ///
    /// # Errors
    ///
    /// 取值不在 `ALL` 中 → [`ModelError::SampleRateUnsupported`]。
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
///
/// 与 [`SampleRate`] 同理手写 serde：契约要求整数。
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
    ///
    /// # Errors
    ///
    /// 取值不在 `ALL` 中 → [`ModelError::BlockSizeUnsupported`]。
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
///
/// **这是采样率的唯一来源**：顶层文档严禁再出现 `sample_rate` 字段。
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
///
/// 有意**不含** `title`/`bpm`/`time_signature`：它们在顶层是唯一权威来源，
/// 元数据层重复一份就会产生"两个事实源"的漂移风险。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectMetadata {
    /// 作品描述。
    ///
    /// `#[serde(default)]` 是**语义**而非兼容 [ADR-0001 D43]: 描述是自由文本注记,
    /// 空串就是它在定义上的"没有描述"状态, 既不伪造事实也不改变工程行为。
    #[serde(default)]
    pub description: String,
    /// 创建时间 (Unix 毫秒)。
    ///
    /// **必需** [ADR-0001 D43]: `0` 与"1970-01-01 创建"这一**真实**时间戳不可区分,
    /// 默认值销毁的是"未知"这一信息本身。
    pub created_at_unix_ms: u64,
    /// 最后修改时间 (Unix 毫秒)。
    ///
    /// **必需** [ADR-0001 D43]: 同 `created_at_unix_ms`, `0` 会伪装成真实时间戳。
    pub modified_at_unix_ms: u64,
    /// 自由标签。
    ///
    /// `#[serde(default)]` 是**语义** [ADR-0001 D43]: 空集就是"没有标签", 是注记字段的
    /// 确定编码, 不参与任何工程行为。
    #[serde(default)]
    pub tags: Vec<String>,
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

fn default_metronome_volume() -> u8 {
    METRONOME_VOLUME_DEFAULT
}

fn is_default_metronome_volume(value: &u8) -> bool {
    *value == METRONOME_VOLUME_DEFAULT
}

/// 通用播放标记点：时间轴上的命名位置，随工程持久化。
///
/// 与 [`TransportConfig::punch_in_tick`] / `punch_out_tick` 的区别：punch 只约束录音落点，
/// 标记点是纯播放导航位置，可任意增删。身份用 `EntityId`（ULID）保证保存重开后仍稳定。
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

/// 走带/录音配置 [ARCH-TR-001]。
///
/// 有意**不含** `bpm`/`time_signature`（顶层唯一权威）与播放头位置
/// （属于 `MODEL-ISO-001` 的挥发性运行态，严禁持久化）。
///
/// 前三个字段全部**必需** [ADR-0001 D43]：它们都是"会改变走带/录音行为"的配置 ——
/// 缺 `metronome_enabled` 会静默关掉节拍器、缺 `count_in_bars` 会静默取消预备拍、
/// 缺 `launch_quantization` 会静默换成一小节量化。这里的默认值不是"空值"，
/// 而是**伪造一个作者从未做过的选择**。
///
/// 后几组可选字段是**后来追加的** [ADR-0001 D43 对 `Option<T>` 的豁免]：punch 打点对、
/// cycle 区间对与播放头保存位。`None` 是"未设"的一等状态，旧工程没有这些键时按未设读取，
/// 逐字节行为不变。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportConfig {
    /// 节拍器是否默认开启。
    pub metronome_enabled: bool,
    /// 节拍器音量（0..=100，百分比）。缺省 100 ⇒ 旧工程逐字节行为不变。
    #[serde(
        default = "default_metronome_volume",
        skip_serializing_if = "is_default_metronome_volume"
    )]
    pub metronome_volume: u8,
    /// 录音前的预备小节数。
    pub count_in_bars: u8,
    /// 场景启动的默认量化。
    pub launch_quantization: LaunchQuantization,
    /// ⭐ Punch-in 打点（tick）。`None` = 未设区间 ⇒ 录音走整段旧口径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub punch_in_tick: Option<u64>,
    /// ⭐ Punch-out 打点（tick）。`None` = 未设区间。
    ///
    /// 与 `punch_in_tick` 同属一个区间：两者同时存在且 `out > in` 才构成合法 punch
    /// 区间（打点时由宿主响亮校验，⛔ 不存非法区间）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub punch_out_tick: Option<u64>,
    /// ⭐ 播放循环（cycle）区间起点（tick）。`None` = 未设区间。
    ///
    /// 与 punch 区间**刻意分开**：punch 约束录音落点，cycle 约束播放循环。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_start_tick: Option<u64>,
    /// ⭐ 播放循环（cycle）区间终点（tick）。`None` = 未设区间。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_end_tick: Option<u64>,
    /// ⭐ 保存的播放头位置（tick）。`None` = 未保存过 ⇒ 打开时恢复到 0。
    ///
    /// 由宿主在保存时从活走带写下、打开时读回（T-FIX-2006185，参考 Logic Pro 保存播放头
    /// 的做法）；⛔ 不是会话态 —— 活播放头仍在 `SessionRuntimeState::playhead_ticks`
    /// （`session.rs`，MODEL-ISO-001），本字段只是跨会话的恢复点，不进提交图谱、不进撤销栈。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead_ticks: Option<u64>,
}

/// 手工 `Default`：`metronome_volume` 必须取文档缺省 100，而不是 `u8` 的
/// derive 缺省 0（T-FIX-2005583：derive 0 会让 Logic 导入与 `default_project()`
/// 的工程节拍器默认静音；其余字段保持 derive 时的缺省不变）。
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
    ///
    /// `None` 是**一等状态**（"无量纲/未标注"），故保留 `#[serde(default)]`
    /// [ADR-0001 D43 第 2 条对 `Option<T>` 的明确豁免]，并与 `skip_serializing_if` 对偶。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

impl ParameterValue {
    /// 校验数值有限性（`NaN`/`±Inf` 无法确定性序列化，一律拒绝）。
    ///
    /// # Errors
    ///
    /// `value` 非有限 → [`ModelError::NonFiniteValue`]。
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
///
/// 只有 `ExternalInstrument` / `ExternalEffect` 可带绑定（[`DeviceDefinition::validate`]
/// 强制执行）；其它 kind 带绑定 ⇒ 模型校验拒绝。`path` 约定：`.vst3` 包路径／
/// 动态库路径／`stub:` 测试桩（仅测试夹具）。缺省 `None` ⇒ 旧文档逐字可读
/// （`serde(default)` + `skip_serializing_if`：无绑定的设备序列化后与加字段前逐字节相同）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PluginBinding {
    /// 插件路径（包／动态库／`stub:` 桩）。
    pub path: String,
    /// 类指名（类名或 CID 十六进制；`None` = 取首个乐器类，由宿主在加载时解析）。
    ///
    /// T-FIX-2012323：`None` 必须不落盘 —— 否则序列化写出 `"class": null`，而
    /// `schemas/project.schema.json` 的 `plugin.class` 是 `{"type": "string"}`（缺省 =
    /// 取首个类），一份写入器自己产出的工程会被 schema 门禁误杀；缺键读回时
    /// `Option` 的隐式缺省同样是 `None`，两边一致。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// ⭐ **插件状态容器字节**（T-FIX-345）：`YBPGST01` 的完整编码（处理器 blob
    /// ＋控制器 blob），由 `yeban_plugin_host::PluginState::encode` 产出。
    ///
    /// 空 `Vec` = **没有保存过状态**（旧工程 / 新装插件）⇒ 加载时保持插件默认值，
    /// ⛔ 不当作"状态为空"去 restore。非空字节在加载 / 离线渲染前必须解码并
    /// `restore_state`；解码失败要**响亮**报错（⛔ 不静默回默认）。
    ///
    /// 为什么落在 `PluginBinding` 而不是 `DeviceDefinition`：状态属于"这台插件
    /// 实例"，与 `path` / `class` 是同一组身份（设备槽位可以换插件，状态必须
    /// 跟着绑定走）；`DeviceDefinition` 的内置设备没有插件状态，放在它上面会
    /// 允许"有状态但没有插件"的非法组合。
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
    ///
    /// **必需** [ADR-0001 D43]：缺了它，一个被旁通的设备会被静默接回信号链 ——
    /// 这是"听得出、但读文件时看不见"的行为反转。
    pub bypassed: bool,
    /// 参数列表。
    ///
    /// **必需** [ADR-0001 D43]：这是设备参数的**唯一**载体，缺了它等于把所有参数值
    /// 静默丢成空集（`Vec` 的默认值在这里不是"没有参数"，而是"参数丢了"）。
    pub params: Vec<ParameterValue>,
    /// 本设备引入的处理延迟（采样点）[ARCH-PDC-001]。
    ///
    /// 规范原文要求"每个插件与内置设备必须精确上报其引入的处理延迟"。PDC 的正确性完全依赖
    /// 这个数字：非实时线程对 `RoutingGraph` 做关键路径分析得到 `L_max`，再给每个分支插入
    /// `D_i = L_max - L_i` 的延迟线，使所有分支在汇合点相位对齐 —— 少报或漏报都会造成
    /// 相位错位，而这种错位用耳朵听不出来、只能靠机械对账发现。
    ///
    /// **必需** [ADR-0001 D43]：本字段曾经 `#[serde(default)]`，理由写的是"这样旧文档仍可读"。
    /// 1.0.0 之前没有任何旧文档，于是那条理由只剩下坏处：`0` 与"这台设备零延迟"这一
    /// **合法**上报值不可区分，缺字段会被静默读成"零延迟设备"，而 PDC 的相位对齐恰恰
    /// 依赖这个数字。缺字段 ⇒ 响亮失败。
    pub latency_samples: u32,
    /// 插件绑定（ADR-0069 D4；`None` = 无绑定，旧文档逐字可读）。
    ///
    /// 只有 `ExternalInstrument` / `ExternalEffect` 可带绑定（见 [`Self::validate`]）。
    /// `params` 是 f32 数值对，路径放不进 ⇒ 绑定必须是一个独立字段，随工程落盘
    /// （会话注册表在进程重启／换机器后丢绑定，不能当事实源）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginBinding>,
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
        }
    }
}

impl DeviceDefinition {
    /// 校验全部参数有限性与插件绑定的 kind 约束。
    ///
    /// # Errors
    ///
    /// 任意参数非有限 → [`ModelError::NonFiniteValue`]；
    /// 插件绑定挂在非外部设备上 → [`ModelError::PluginBindingKindMismatch`]。
    pub fn validate(&self) -> Result<(), ModelError> {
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
///
/// 覆盖音轨音量/声相、**发送增益**（`SendGain`，通过路由边寻址）、
/// 设备参数与宏。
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
    ///
    /// 取值是控制器的**原始 7 位值** `0..=127`（⛔ 不是归一化的 `0.0..=1.0`）：
    /// SFZ 的 `*_onccN` / `*_ccN` / `*_curveccN` 与 `loccN`/`hiccN` 门控都以
    /// `0..=127` 的整数为域，模型这一侧若归一化，每次跨界都要乘除一次并引入舍入
    /// ⇒ 离线渲染与实时路径的读数会不一致。单位因此是 [`AutomationUnit::Native`]，
    /// 固有值域是 `[0, 127]`。
    ///
    /// `controller` 的合法域是 `0..=127`。模型**不**新增错误变体来拒绝越界
    /// （新增变体会让下游 `code_for_model` 的穷举 match 编译失败），
    /// 越界值的裁定在消费侧：渲染层把 `controller > 127` 的泳道**整条忽略**
    /// （见 `yeban-render` 的 `CcProbe`），MCP 的写入入口按参数域拒绝。
    MidiCc {
        /// 目标音轨。
        track_id: EntityId,
        /// 控制器号（`0..=127`）。
        controller: u8,
        /// MIDI 通道（`0..=15`）；`None` = 旧文档缺省，导出时沿用本轨通道。
        ///
        /// T-FIX-2003178：同一控制器在不同通道上是不同的事实。旧模型只有
        /// `(track, controller)` ⇒ 导入按首通道胜出、导出统一写首音符通道，
        /// 多通道 SMF 的踏板/表情会静默作用到错误通道。旧文档没有这个键 ⇒
        /// 读作 `None`，导出仍按本轨通道（与修前字节相同）；新导入总是写
        /// `Some(原通道)`，并落进目标身份里。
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
    ///
    /// `获得值 = 目标静态值 + depth × macro_value`（`macro_value` 是 0..=1 的
    /// 宏位置）⇒ `depth` 是"宏走到 1.0 时相对目标静态值的偏移"，单位与目标相同
    /// （增益的 dB、声相的位置、设备参数的原生单位）。例如增益目标 `depth = 6.0`
    /// 且 `macro_value = 1.0` ⇒ `+6 dB`。
    ///
    /// 这**不是**归一化比例：早先的 `0.0..=1.0` 值域把它当成了标量，级联点因此
    /// 只能写归一化值（任务单 `#293` 登记的缺口；`#297` 接线时裁决改成目标单位）。
    /// 旧文档里的 `depth = 0.8` 仍然合法，但含义从"80%"变成"目标单位的 0.8"。
    pub depth: f32,
}

impl MacroMapping {
    /// 校验映射深度。
    ///
    /// `depth` 的单位由目标决定（dB / 位置 / 参数原生单位），模型层只知道它必须
    /// 有限；取值域属于设备/参数层，⛔ 不再在这里套一个 `0.0..=1.0`。
    ///
    /// # Errors
    ///
    /// 深度非有限 → [`ModelError::NonFiniteValue`]。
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
///
/// 三个字段全部**必需** [ADR-0001 D43]：`name` 是实体的标签（与 `TrackV3::name` /
/// `DeviceDefinition::name` 这两个无默认值的同族字段一致）、`value` 是宏当前取值、
/// `mappings` 是宏的全部去向 —— 缺任何一个都会静默改变宏的行为。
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
    ///
    /// # Errors
    ///
    /// 位置非有限或不在 0.0..=1.0，或任一映射非法。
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
    ///
    /// **必需** [ADR-0001 D43]：默认 `Linear` 会**伪造一条作者没画过的曲线**，
    /// 而曲线形状直接改变求值结果（渲染/引擎都按它插值）。
    pub curve: CurveType,
}

impl AutomationPoint {
    /// 校验数值有限性。
    ///
    /// # Errors
    ///
    /// `value` 非有限 → [`ModelError::NonFiniteValue`]。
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
///
/// 为什么不把单位存进泳道：单位是**目标语义**的一部分（音量/发送增益必然是 dB、
/// 声相必然是双极、宏必然是 0..=1），把它再抄一份到泳道上只会造出两份会漂移的
/// 事实源（同 ADR-0001 D28 的理由）。规范没有给这个枚举命名，裁决见
/// `docs/ledger/model-automation-notes.md`。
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
///
/// ## 为什么字段私有、`Deserialize` 手写
///
/// `min > max` 的区间是一个**无法求值的状态**：按界面轴去缩放会把整条曲线画反，
/// 按引擎去钳位会把所有值钳到一端。模型层没有（也不希望新增）一个"区间反了"的
/// `ModelError` 变体 —— 新增变体会让下游 `yeban-mcp` 的
/// `code_for_model` 穷举 match 编译失败。于是这里把该状态**做成不可表示**：
/// 字段私有 + 构造与反序列化都把两端点按定义排序，`min <= max` 与有限性因此是
/// 类型不变量，而不是一条需要报错的检查。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutomationValueDomain {
    min: f32,
    max: f32,
}

impl AutomationValueDomain {
    /// 由两个端点构造：端点按定义**排序**为闭区间 `[min, max]`（这不是"修正输入"，
    /// 而是本区间的定义 —— 区间与端点的书写顺序无关）。
    ///
    /// # Errors
    ///
    /// 任一端点非有限 → [`ModelError::NonFiniteValue`]（非有限值无法确定性序列化）。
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
///
/// 规范四份正文都没有给"读/写模式"命名或定义（实测：只有 `CurveType`/`AutomationLane`
/// 这些类型名），因此这是本线的工程裁决，代价与依据记在
/// `docs/ledger/model-automation-notes.md`。
///
/// `Off` 仍是 `Default` 的派生值（用于内存构造），但 [ADR-0001 D43] 之后它**不再**是
/// 反序列化的兜底：`AutomationLane::write_mode` 缺失即报错。"不录制"是唯一的**安全**
/// 默认（默认"录制"会凭空产生写入），但它仍然是一个**选择**，必须被显式写出。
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
///
/// ## 泳道身份 = `AutomationTarget`
///
/// 泳道**没有**第二个身份字段：它在 `TrackV3::automation_lanes` 里的键就是
/// [`AutomationTarget`]，并且结构体里那份 `target` 必须与键一致（否则
/// [`ModelError::AutomationLaneTargetMismatch`]）。刻意不引入 `id: EntityId`：
/// 两个身份必然漂移（ADR-0001 D28 的同一理由），而寻址/撤销/下游调用全都按目标走。
///
/// ## 字段的必需性 [ADR-0001 D43]
///
/// - `read_enabled` / `write_mode` / `points` **必需**：它们曾经的 `#[serde(default)]`
///   唯一理由就是"旧工程可读"，而 `read_enabled = true` / `write_mode = Off` 本身就是
///   完整表达，写出来零成本。缺字段 ⇒ 响亮失败，绝不静默补一个开关状态。
///   与之配套，二者**不再** `skip_serializing_if`：否则本写入器写出的文档（默认值被省略）
///   会被本读取器拒绝 —— 宽容读与省略写必须同时取消。
/// - `domain` 保留 `#[serde(default)]`：它是 `Option<T>`，`None` 是**一等语义**
///   （"派生自目标"，见 [`AutomationLane::effective_domain`]），不是兼容让步。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AutomationLane {
    /// 该泳道控制的目标。
    pub target: AutomationTarget,
    /// 自动化点集合，键为点身份（`BTreeMap` 保证迭代顺序确定）[MODEL-AST-003]。
    ///
    /// **必需**：空泳道的确定编码是 `{}`（本写入器总是写出它），缺键意味着文件被截断。
    pub points: BTreeMap<EntityId, AutomationPoint>,
    /// **读**开关：走带/离线渲染是否应用本泳道。`false` 表示泳道被关掉
    /// （求值入口返回"无自动化值"，而不是返回曲线上的值）。
    ///
    /// **必需**：开关状态不许被默认值伪造 —— 缺 `read_enabled` 的文档会被静默当成
    /// "读打开"，于是被作者关掉的自动化悄悄生效。
    pub read_enabled: bool,
    /// **写**模式（录制）。
    ///
    /// **必需**：`Off` 是一个**选择**（"不录制"），不是一个可以省略的空值。
    pub write_mode: AutomationWriteMode,
    /// 该泳道的显式取值域覆盖；`None` 表示取目标的固有值域
    /// （见 `AutomationLane::effective_domain`）。
    ///
    /// `None` 是**一等语义**（"派生自目标"，信息不丢失），故保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<AutomationValueDomain>,
}

impl AutomationLane {
    /// 隐式泳道的规范形状：`SetAutomationPoint` 首次触碰某目标时创建的那一条。
    ///
    /// 这个形状是"隐式"的判据（[`AutomationLane::is_implicit`]）：它**不允许被持久化**
    /// —— 增删采样点会自动创建/回收它，因此它存不存在完全由文档里有没有点决定。
    #[must_use]
    pub fn implicit(target: AutomationTarget) -> Self {
        Self {
            target,
            points: BTreeMap::new(),
            read_enabled: true,
            write_mode: AutomationWriteMode::Off,
            domain: None,
        }
    }

    /// 是否与隐式泳道**逐位不可区分**（无点 + 全默认属性）。
    ///
    /// 这样的泳道不会被持久化：`SetAutomationLane` 拒绝创建它
    /// （否则撤销无法判定泳道该不该存在），`RemoveAutomationPoint` 在点被移空时回收它。
    #[must_use]
    pub fn is_implicit(&self) -> bool {
        self.points.is_empty()
            && self.read_enabled
            && self.write_mode.is_off()
            && self.domain.is_none()
    }

    /// 校验泳道自身：采样点的键/身份一致、取值有限。
    ///
    /// # Errors
    ///
    /// 键与 `point.id` 不一致 → [`ModelError::EntityKeyMismatch`]；
    /// 取值非有限 → [`ModelError::NonFiniteValue`]。
    pub fn validate(&self) -> Result<(), ModelError> {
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
///
/// 为什么不序列化成 JSON 对象：`serde_json` 要求对象键是字符串，而
/// [`AutomationTarget`] 是结构化枚举（JSON 对象），当不了键。
/// 数组顺序由 `BTreeMap` 的键序（[`AutomationTarget`] 的 `Ord`）保证确定，
/// 因此同一工程两次导出的字节完全相同 [MODEL-AST-003]。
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
    ///
    /// **必需** [ADR-0001 D43]：缺了它会把一个打开的循环静默变成关闭。
    pub enabled: bool,
    /// 循环起点 (tick)。
    ///
    /// **必需** [ADR-0001 D43]：缺了它会把循环区间静默搬到 tick 0。
    pub start_tick: u64,
    /// 循环终点 (tick)。
    ///
    /// **必需** [ADR-0001 D43]：`0` 与一个真实的循环终点不可区分。
    pub end_tick: u64,
}

impl LoopConfig {
    /// 校验循环区间。
    ///
    /// # Errors
    ///
    /// 启用循环但 `end_tick <= start_tick` → [`ModelError::ZeroDuration`]。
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
    ///
    /// **必需** [ADR-0001 D43]：片段标签是实体自身的一部分（同族字段
    /// `TrackV3::name` / `DeviceDefinition::name` 都没有默认值）。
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
        ///
        /// **必需** [ADR-0001 D43]：这是音符的**唯一**载体，缺键等于静默丢掉整个片段
        /// 的音乐内容（空片段的确定编码是 `{}`）。
        notes: BTreeMap<EntityId, MidiNote>,
    },
    /// 音频片段：内容寻址的资产引用 + 增益。
    Audio {
        /// 资产哈希（CAS 键）[MODEL-AST-007]。
        asset: AssetHash,
        /// 片段增益 (dB)。
        ///
        /// **必需** [ADR-0001 D43]：`0.0` 是一个**真实增益**（单位增益），不是一个
        /// "未填"标记 —— 缺字段会让一个 -1.5 dB 的片段静默变成 0 dB。
        /// 对比 [`RoutingEdge::gain_db`]：那里"单位增益"被显式建模成 `Option::None`，
        /// 是**语义**；这里的裸 `f32` 只能靠"必须写出来"来消除同样的歧义。
        gain_db: f32,
        /// 弹性拉伸比（输出秒 / 输入秒；`1.0` = 原速）。
        ///
        /// 与 `gain_db` 不同，这个字段**有**一等默认：`1.0` = 不变形 ⇒
        /// `#[serde(default)]` ＋ 恒等时 `skip_serializing_if` 让旧工程
        /// **逐字节不变**。值域 0.25..=4.0（见 [`AudioClipTransform::validate`]）。
        #[serde(
            default = "default_audio_stretch_ratio",
            skip_serializing_if = "is_identity_stretch_ratio"
        )]
        stretch_ratio: f32,
        /// 音高移动（音分；正值升高，`0.0` = 不移调），与拉伸比**独立**。
        ///
        /// 时长由 `stretch_ratio` 决定；本字段只移动基频。默认 `0.0` ⇒
        /// 旧工程不落盘，`#[serde(default)]` 让缺键按原调读取。
        #[serde(
            default = "default_audio_pitch_shift_cents",
            skip_serializing_if = "is_zero_pitch_shift_cents"
        )]
        pitch_shift_cents: f32,
    },
}

/// 音频片段的两项弹性参数（[`ClipContent::Audio`] 的**只读投影**）。
///
/// 之所以单独成类型：引擎/离线渲染/检查器需要把「同一个片段的两项参数」
/// 作为一个整体传，不各自拆两个 `f32` 形参（拆开容易把两者顺序写反）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioClipTransform {
    /// 弹性拉伸比（输出秒 / 输入秒；`1.0` = 原速）。
    pub stretch_ratio: f32,
    /// 音高移动（音分；`0.0` = 不移调）。
    pub pitch_shift_cents: f32,
}

impl Default for AudioClipTransform {
    fn default() -> Self {
        Self {
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
        }
    }
}

impl AudioClipTransform {
    /// 两项都是恒等值（原速、原调）。
    #[must_use]
    pub fn is_identity(self) -> bool {
        self.stretch_ratio == 1.0 && self.pitch_shift_cents == 0.0
    }

    /// 校验值域与有限性。
    ///
    /// # Errors
    ///
    /// 非有限 ⇒ [`ModelError::NonFiniteValue`]；拉伸比越界 ⇒
    /// [`ModelError::AudioClipStretchOutOfRange`]；音高移动越界 ⇒
    /// [`ModelError::AudioClipPitchOutOfRange`]。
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
    ///
    /// # Errors
    ///
    /// MIDI 片段：任一音符非法，或音符集合的键与其 `id` 不一致；
    /// 音频片段：增益非有限。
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
                ..
            } => {
                if !gain_db.is_finite() {
                    return Err(ModelError::non_finite(
                        "clip.audio.gain_db",
                        f64::from(*gain_db),
                    ));
                }
                AudioClipTransform {
                    stretch_ratio: *stretch_ratio,
                    pitch_shift_cents: *pitch_shift_cents,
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

    /// 音频片段的两项弹性参数；MIDI 片段返回 `None`。
    ///
    /// 这是引擎、离线导出、检查器**唯一**的读取入口：字段本身不公开成
    /// 两个裸值，避免调用方把 `stretch_ratio` / `pitch_shift_cents` 写反。
    #[must_use]
    pub fn audio_transform(&self) -> Option<AudioClipTransform> {
        match self {
            Self::Midi { .. } => None,
            Self::Audio {
                stretch_ratio,
                pitch_shift_cents,
                ..
            } => Some(AudioClipTransform {
                stretch_ratio: *stretch_ratio,
                pitch_shift_cents: *pitch_shift_cents,
            }),
        }
    }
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
    ///
    /// **必需** [ADR-0001 D43]：这是一个**子结构**，默认值会凭空造出一个"循环关闭、
    /// 区间 0..0"的配置，而不是表达"作者没配置循环"。
    pub loop_config: LoopConfig,
    /// 是否静音。
    ///
    /// **必需** [ADR-0001 D43]：缺了它会把一个静音的摆放静默放出来（可听的行为反转）。
    pub muted: bool,
    /// 摆放偏移（单位：采样，有符号）。
    ///
    /// 手动相位对齐第一层：整段摆放沿时间轴平移，渲染时在 tick→帧换算**之后**
    /// 加到帧位置上（负值结果夹到 0）。范围
    /// ±[`crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES`]（48 kHz 下 ±100 ms）。
    ///
    /// `None` 是一等状态（“无偏移”），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ **默认（无偏移）的工程逐字节不变**：本字段为 `None` 时**不落盘**。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_samples: Option<i32>,
    /// 淡入时长（tick，必须 > 0）。`None` = 不淡入。
    ///
    /// T-FIX-374：与 [`Self::fade_out_ticks`] 一起把摆放的两端变成等功率包络，
    /// 消除拼接硬切。两者可以同时给，但 `fade_in + fade_out <= duration_ticks`
    /// （否则两个包络会在中间互相吃掉，淡入还没到 1 就开始淡出）。
    ///
    /// `Option` + `serde(default)` + `skip_serializing_if` 与 `offset_samples`
    /// 同一条 D43 豁免 ⇒ 默认（无 fade）的工程**逐字节不变**。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in_ticks: Option<u64>,
    /// 淡出时长（tick，必须 > 0）。`None` = 不淡出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out_ticks: Option<u64>,
    /// 素材内起始采样（帧，0 起）。`None` = 从素材第 0 帧开始。
    ///
    /// 与 [`Self::offset_samples`] 分工不同：`offset_samples` 把**整段摆放沿时间轴平移**
    /// （相位对齐）；本字段只改**从素材的哪一帧开始读**，不移动摆放的时间轴，也不改变
    /// 摆放时值。音频片段切分时，右半段用切点相对摆放起点的采样数填写本字段 ⇒
    /// 右半段从切点继续，而不是从素材第 0 帧重放。
    ///
    /// `None` 是旧工程/未裁剪摆放的一等状态：`serde(default)` +
    /// `skip_serializing_if` ⇒ 默认（从 0 读）的工程逐字节不变；渲染侧按 `0` 处理。
    /// 循环展开时，每一遍的素材帧还会再叠加循环区间相对摆放起点的偏移。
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
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        }
    }
}

impl ClipPlacement {
    /// 校验摆放自身的取值范围。
    ///
    /// # Errors
    ///
    /// 时值为零 → [`ModelError::ZeroDuration`]；循环区间非法 → [`ModelError::ZeroDuration`]；
    /// 偏移越界 → [`ModelError::ClipOffsetOutOfRange`]。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.duration_ticks == 0 {
            return Err(ModelError::ZeroDuration);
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
        self.loop_config.validate()
    }
}

/// 一条 comp（激活）区间：摆放内的一段 tick 改播**另一条候选 take**。
///
/// 起点/终点都是**相对摆放 start_tick** 的 tick 偏移（含起点、不含终点）⇒
/// 移动摆放（crate::ops::Op::MoveClipPlacement）不需要改写 comp 区间，
/// 区间跟着摆放一起走。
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
///
/// 住在工程级 take_groups 表里，**键就是摆放身份**（一条摆放至多一组）——
/// 这样 ClipPlacement 保持 Copy（它被实时路径按值搬运），旧工程没有本表时
/// 逐字节不变（空表不写出）。
///
/// ## 不变量（YebanProjectV1::validate 机械检查）
///
/// 1. id == 键 == 承载它的摆放身份，且该摆放身份在整个工程里**唯一**；
/// 2. takes 非空、互不重复、逐条指向 clip_pool 里的**音频**片段；
/// 3. active_take < takes.len()，且摆放自己的 clip_id **恒等于**
///    takes[active_take]（切换激活 take 由工程 op 同步两侧）；
/// 4. 带 take 组的摆放**不得开启循环** —— comp 切段与循环展开叠加会让
///    "哪一遍从哪一帧读" 变成两套互相覆盖的时间轴 ⇒ 装载时就响亮拒绝；
/// 5. comp_regions 按 start_tick 升序、互不重叠、每条 end_tick <= duration_ticks
///    且 take < takes.len()。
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
    /// 取第 take 条候选片段身份；越界返回 None（校验会拒收，渲染时按静音跳过）。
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
    /// 切换激活 take 的 op 在写入前的一刻两侧本来就不一致，由 op 负责同步）。
    ///
    /// # Errors
    ///
    /// 空组 / 重复候选 / 候选不是音频 / 片段不存在 / 激活下标越界 /
    /// 带循环 / comp 区间越界或重叠 ⇒ 对应的 ModelError。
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
///
/// 没有 take 组的摆放投影成**一段**（与 placement.clip_id 逐字相同）；
/// 有 take 组时按 comp_regions 切段，相邻同片段的区间合并。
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
    ///
    /// - 没有 take 组 ⇒ **恰好一段**，片段身份与区间就是摆放本身
    ///   （旧工程逐位不变：所有既有渲染路径看到的都是这一种）；
    /// - 有 take 组 ⇒ 按 comp 区间切段：区间外播激活 take，区间内播该区间指定的
    ///   take；相邻同片段区间合并。
    ///
    /// 越界载荷按"静音跳过"防御（装载期的 YebanProjectV1::validate 已经拒收，
    /// 走不到这里）—— ⛔ 不 panic、⛔ 不发明第三条 take。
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
///
/// ## 为什么是"路径"，而不是"已解析的乐器"
///
/// 本结构只带一个**路径字符串**，刻意**不**含任何运行时对象 —— 没有
/// `SfzInstrument`、没有 PCM、没有 `Vec<f32>`。理由有三条：
///
/// 1. [`YebanProjectV1`] 是**持久化 AST**：它的每一位都必须能确定性序列化、
///    跨进程逐字节复现 [MODEL-AST-003]，而解析后的乐器带着浮点 PCM 与
///    来自文件系统的顺序（违反红线 4 的确定性要求，也违反 [MODEL-ISO-001]
///    的"持久化 / 运行态物理隔离"）。
/// 2. 本仓**既有的外部文件引用形状**就是这样：音频片段用内容寻址的
///    [`AssetHash`] 指向 `assets` 表，而**路径**住在
///    [`AssetMetadata::original_path`]（`String`，"仅留痕，不参与寻址"）。
///    本结构照那一族的**路径留痕**那一半做：⛔ 不做 CAS —— 采样器定义文件
///    必须**留在磁盘上**（它自己再用相对路径引用一批样本），归档进 CAS 无从解析。
/// 3. "怎么读它"不属于模型：把路径摊平成引擎快照是**控制侧**的事
///    （`yeban-engine` 的 `SfzPlan::prepare_with_samples` →
///    `EngineSnapshot::with_sfz`）。模型只回答"哪条轨用哪份文件"。
///
/// ## 校验
///
/// ⛔ **本结构不发明任何路径校验**：非空、存在性、扩展名、绝对/相对一律**不查**。
/// 与 [`AssetMetadata::original_path`] / [`TrackV3::color`] 同一口径 —— 模型把
/// 路径当**留痕字符串**收下，读到不存在的文件是**控制侧**要响亮的错（`yeban-sfz`
/// 已经会对缺失样本计数并静音，见 `sfz-needs-7`）。
///
/// ## 引擎侧今天怎么用它（任务单 `#78` 之后；台账 `R734`）
///
/// ⭐ `EngineSnapshot::from_project` **消费**本字段：把 `path` **原样**投影成
/// **待摊平项** `sfz_pending`（`yeban-engine` 的 `PendingSfz`）—— 快照携带的事实
/// **到此为止**，它只是一个路径字符串。⛔ 引擎侧**不读盘**：控制侧的次序是
/// `sfz_pending()` →（读盘／解析／解码）→ `SfzPlan::prepare_with_samples` →
/// `EngineSnapshot::with_sfz`（后者**取代**待摊平项）。⭐ **摊平仍在控制侧**，
/// 实时侧只读摊平后的表 ⇒ `sampler: Some(…)` 与 `None` 的渲染输出**逐位相同**
/// （判据见 `yeban-engine` 的 `tests/sfz_instrument.rs` S21／S22／S23）。
///
/// ⇒ 本结构仍是"模型能表达 + 能序列化 + 不改变旧工程"的**最小入口**
/// （`sfz-needs-5` 的模型面那一半）。⚠ 说"已全链打通"是**过头**的：
/// 模型只负责陈述"哪条轨用哪份文件"，把路径变成声音的那一段**不在引擎里**。
///
/// ⚠ 契约侧覆盖（任务单 `#81`）：`schemas/project.schema.json` 的
/// `tracks[*].sampler` 分支由 `tests/schema_sampler_branch.rs` 常驻钉住
/// （形状与 `SamplerBinding` 一致 ＋ 正/反向实例）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SamplerBinding {
    /// 采样器定义文件路径（原样留痕，⛔ 模型不解析、不规范化、不查存在性）。
    pub path: String,
    /// ⭐ **手动八度覆盖**（阶段 2 (c)，半音；设计 `docs/ledger/sfz-core-notes.md` §14.4）。
    ///
    /// 只许八度档：`−24 / −12 / 0 / +12 / +24`（见 [`Self::is_valid_octave_override`]）。
    /// ⚠ **`None` 与 `Some(0)` 语义不同**（这是本字段存在的理由）：`None` ＝ 未设
    /// ⇒ 装载时跑 (b) 自动检测；`Some(_)` ＝ 用户已裁决 ⇒ (b) **停跑**，外部移位
    /// 直接取该值（`Some(0)` ＝ 明确不移位）。因此本字段必须能区分两者 ⇒
    /// `Option` + `#[serde(default)]` + `None` 不落盘（D43 豁免形状，旧工程
    /// 字节不变；已登记 `#.tracks.*.sampler.note_octave_override`）。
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
    /// 等）⇒ `None`（退回自动检测，⛔ 不把非法值施加到乐器上）。
    #[must_use]
    pub fn effective_octave_override(&self) -> Option<i32> {
        self.note_octave_override
            .filter(|value| Self::is_valid_octave_override(*value))
    }
}

/// 一条音轨至多容纳的逐件链组数 (设计 R3：组数硬上限，超限响亮拒绝)。
pub const MAX_LANE_CHAINS_PER_TRACK: usize = 16;

/// 逐件链增益的合法值域下限（dB）：−60 dB 的线性系数是 0.001，
/// 再低与静音无听感差别，作为修剪下限足够。
pub const LANE_CHAIN_GAIN_DB_MIN: f32 = -60.0;

/// 逐件链增益的合法值域上限（dB）：逐件相对电平的抬升上限，
/// 与鼓总线削波驱动的上限同量级（+24 dB = 线性 16 倍）。
pub const LANE_CHAIN_GAIN_DB_MAX: f32 = 24.0;

/// 逐件（per-lane）处理链：按 GM 键组寻址的一条独立设备链。
///
/// 一件鼓 = 一组 GM 键；一组键共享一条链。组单位与 SFZ 的 exclusive/choke
/// 组对齐：同一 choke 组内的键（如闭镲 42 / 脚踏 44 / 开镲 46）必须同组，
/// 拆开会破坏掐音语义，生成期校验会响亮拒绝拆分（见 `yeban-theory` 的
/// 逐件链生成校验）。
///
/// 规范化形态（[`validate_lane_chains`] 强制，非规范化输入响亮拒绝、
/// 不静默重排）：`keys` 组内严格升序、非空；各组键互不重叠；组按首键
/// 升序排列；组数至多 [`MAX_LANE_CHAINS_PER_TRACK`]。链内设备
/// `latency_samples` 必须为 0：逐件分支不做 PDC，非零延迟设备拒绝入链。
/// 逐件链参数 v1 不接自动化（无对应 `AutomationTarget`）。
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
    ///
    /// 与 `pan` 同族的组级标量覆盖：施加点在组链之后、组声相之后、
    /// 求和之前，离线与实时两路同位同序。原声系逐件的相对电平自此
    /// 有独立落点，不再只能靠改力度硬凑（力度还兼选 SFZ 力度层，
    /// 拿它凑电平会连音色一起改）。值域
    /// [`LANE_CHAIN_GAIN_DB_MIN`]..=[`LANE_CHAIN_GAIN_DB_MAX`]，
    /// [`validate_lane_chains`] 强制：非有限或越界响亮拒绝。
    /// `None` 时不落盘 ⇒ **无增益段的工程逐字节不变**。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f32>,
}

/// 校验一组逐件链的规范化形态（组数上限、组内升序非空、组间不重叠、
/// 组序、设备合法且零延迟、声相范围、增益范围）。
///
/// [`TrackV3::validate`] 与 `Op::SetTrackLaneChains` 的前置校验共用本函数，
/// 两条入口同一口径。
///
/// # Errors
///
/// 任一规范化条件不满足 → 对应的 [`ModelError`] 逐件链变体；
/// 链内设备自身非法 → 冒泡 [`DeviceDefinition::validate`] 的错误。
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

/// 音轨 [MODEL-AST-002]。
///
/// `folder_id` **仅**用于界面层树状折叠，严禁承载音频信号语义
/// [ROAD-M1-002]：音频连接一律由 [`RoutingGraph`] 表达。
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
    /// 静音。
    pub mute: bool,
    /// 独奏。
    pub solo: bool,
    /// 独奏安全（不被其它轨的 solo 静音）。
    ///
    /// **必需** [ADR-0001 D43]：它改变 solo 的混音结果，且与同族字段
    /// `mute` / `solo`（都无默认值）对称 —— 三个混音开关要么都写，要么都别写。
    pub solo_safe: bool,
    /// 轨延时（单位：采样，有符号）。
    ///
    /// 手动相位对齐第一层：整条轨的输出沿时间轴平移，渲染时按采样精确施加。
    /// 正值 = 推后（晚出声），负值 = 提前。范围
    /// ±[`crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES`]（48 kHz 下 ±100 ms）。
    /// 施加点在 PDC 补偿**之后**、求和之前（[ARCH-PDC-001] 的反向约束：
    /// 绝不能写进 `DeviceDefinition::latency_samples`，否则 PDC 会把它当成
    /// 设备固有延迟、抬高 `L_max`、在汇合点抹平相对偏移）。
    ///
    /// `None` 是一等状态（“无延时”），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ **默认（无延时）的工程逐字节不变**：本字段为 `None` 时**不落盘**。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_samples: Option<i32>,
    /// 极性反转（这条轨的输出乘 -1）。
    ///
    /// 手动相位对齐第一层：与 `delay_samples` 同一施加点（PDC 之后、求和之前），
    /// 实时与离线两路都生效。
    ///
    /// `None` 是一等状态（“不反转”），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ **默认（不反转）的工程逐字节不变**。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert_polarity: Option<bool>,
    /// 轨级调律偏移（单位：音分，有符号；恒定，全轨音符共用）。
    ///
    /// B8（第四份报告，本轮最想要）：一条轨整体偏离标准音高时（库录偏、
    /// 非 440 Hz 基准如 432 Hz）在轨上一次性修正，⛔ 不用逐键弯音补偿。
    /// 渲染时把它当**增量**加进音分换算：SFZ 侧 `playback_rate` 的 `tune` 之上
    /// 再乘 `2^(cents/1200)`，复音侧 `note_to_hz` 之上乘同一乘子（同一份换算，
    /// 见 `yeban-sfz` 的 `tune_ratio_from_cents`）。
    ///
    /// `None` 是一等状态（"无偏移"），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ **默认（无偏移）的工程逐字节不变**：本字段为 `None` 时**不落盘**。
    /// 值域 ±[`crate::music::TRACK_TUNE_MAX_ABS_CENTS`]（与 SFZ `tune`
    /// opcode 域 `-100..=100` 对齐；覆盖 −100 与约 −31.8 两个实测锚点）。
    /// 只做轨级，⛔ 不做库级：SFZ region 自带的 `tune` 已存在且不动，两者相加。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tune_offset_cents: Option<f64>,
    /// 录音就绪（arm，T-FIX-2005076）。
    ///
    /// **落盘 + 可撤销的一等模型状态**，⛔ 不再是"只活在 UI 属性里"的界面开关：
    /// 它是 [`crate::ops::Op::SetTrackArmed`] 唯一写的字段，也是
    /// [`crate::record_landing`] 那类落点解析的**第一优先级**来源
    /// （待录 ⇒ 录音落到这条轨，不管当前选中哪条）。
    ///
    /// `None` 是一等状态（"未待录"），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ **默认（未待录）的工程逐字节不变**：本字段为 `None` 时**不落盘**，
    /// 旧工程（没有这个键）读回来就是"未待录"。
    ///
    /// 为什么用 `Option<bool>` 而不是 `bool`：D43 只允许 `Option<T>` 带
    /// `serde(default)`，而 `bool` 一旦成为**必需**字段，所有已发布的工程文件都会
    /// 缺键被拒读、默认工程也不再逐字节不变。`Some(false)` 与 `None` 语义相同，
    /// 但写入端**只写 `Some(true)`**（[`crate::ops::Op::SetTrackArmed`] 关掉时归一到
    /// `None`），因此内存里不存在"两种都算关"的歧义。
    ///
    /// ⚠ 只有音频轨可待录（[`TrackV3::kind`] == [`TrackKind::Audio`]）；这条不变量由
    /// `Op::SetTrackArmed` 的前置条件保证，[`TrackV3::validate`] 不重复检查 ——
    /// 与 `mute` / `solo` 一样，字段本身不限制轨道种类。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armed: Option<bool>,
    /// 轨道冻结（T-FIX-2005087，冻结 S1 模型地基）。
    ///
    /// **落盘 + 可撤销的一等模型状态**，与 [`TrackV3::armed`] 同形：
    /// 它是 [`crate::ops::Op::SetTrackFrozen`] 唯一写的字段。
    ///
    /// `None` 是一等状态（"未冻结"），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ **默认（未冻结）的工程逐字节不变**：本字段为 `None` 时**不落盘**，
    /// 旧工程（没有这个键）读回来就是"未冻结"。
    ///
    /// 为什么用 `Option<bool>` 而不是 `bool`：与 `armed` 同一条理由 —— D43 只允许
    /// `Option<T>` 带 `serde(default)`，而 `bool` 一旦成为**必需**字段，所有已发布的
    /// 工程文件都会缺键被拒读、默认工程也不再逐字节不变。`Some(false)` 与 `None` 语义相同，
    /// 但写入端**只写 `Some(true)`**（[`crate::ops::Op::SetTrackFrozen`] 解冻时归一到
    /// `None`），因此内存里不存在"两种都算关"的歧义。
    ///
    /// ⚠ 本字段**不限制轨道种类**（与 `armed` 仅限 Audio 不同）：冻结是对整条轨的渲染旁路，
    /// MIDI / Audio / Aux 轨同样可冻结；冻结后的播放取哪路音频由 S2 的渲染旁路按轨种落实，
    /// [`TrackV3::validate`] 不重复检查 —— 与 `mute` / `solo` 一样，字段本身不限制轨道种类。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<bool>,
    /// 所属折叠文件夹（**仅界面语义**）。
    ///
    /// `None` 是**一等状态**（"不折叠进任何文件夹"），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<EntityId>,
    /// 该轨作为文件夹时是否折叠（**仅界面语义**，T-FIX-2006437）。
    ///
    /// `None` 是**一等状态**（"展开 / 不是文件夹"），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ **默认（展开）的工程逐字节不变**：本字段为 `None` 时**不落盘**。
    /// 只有 [`crate::ops::Op::SetTrackCollapsed`] 写它，且只在折叠时写 `Some(true)`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_collapsed: Option<bool>,
    /// 界面色标。
    ///
    /// `None` 是**一等状态**（"不设色，投影时回退品牌分支 `#2C3A63`"），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// 采样器绑定（这条轨用哪一份外部采样器定义文件）。
    ///
    /// `None` 是**一等状态**（"这条轨不用采样器"），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ ⭐ **默认（不带 SFZ）的工程逐字节不变**：本字段为 `None` 时**不落盘**。
    ///
    /// ⚠ 形状说明与"为什么是路径而不是已解析乐器"见 [`SamplerBinding`]。
    /// ⚠ 本字段**不影响** `devices` 设备链：它是一条**平行的**可选绑定，
    /// ⛔ 不是第五档 [`DeviceKind`]（那会改 `DeviceKind` 的规范四档、破坏它的
    /// `Copy`，并让 `yeban-mcp` 里四处**穷举** `DeviceKind` 的 match 失配）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<SamplerBinding>,
    /// 预制状态（这条轨当前用的预制、旁通与默认加载开关，设计稿 §2.6）。
    ///
    /// `None` 是一等状态（“这条轨不用预制”），保留 `#[serde(default)]`
    /// [ADR-0001 D43 对 `Option<T>` 的豁免]，并与 `skip_serializing_if` 对偶
    /// ⇒ **默认（无预制）的工程逐字节不变**：本字段为 `None` 时**不落盘**
    /// （与 `sampler` 字段同一口径）。`Box` 是刻意的：`TrackV3` 住在
    /// `NoteOp::AddTrack` 里，状态内联会把枚举最大变体撑过 clippy 的
    /// `large_enum_variant` 线（`TrackPresetState` 含快照的两个 `Map` 与两个
    /// `Vec`，约 128 字节）；`None` 占 8 字节。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Box<crate::preset::TrackPresetState>>,
    /// 设备链（有序）。
    ///
    /// **必需** [ADR-0001 D43]：设备链是音轨内容的一部分，缺键等于静默清空整条链。
    pub devices: Vec<DeviceDefinition>,
    /// 逐件（per-lane）处理链组（按 GM 键组寻址，见 [`LaneChainDef`]）。
    ///
    /// **可选**：与 `devices` 的「必需」口径不同，本字段是逐件处理线
    /// （per-lane）落地时**新增**的字段，存量工程文件里根本不存在这个键；
    /// 缺省 = 空表 = 无逐件链，旧工程逐字节可读、行为逐位不变。空表时
    /// `skip_serializing_if` 不落盘 ⇒ 无逐件链的工程序列化形态与引入本
    /// 字段之前完全一致。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lane_chains: Vec<LaneChainDef>,
    /// 宏。
    ///
    /// **必需** [ADR-0001 D43]：同上，缺键等于静默清空全部宏（连同它们的映射）。
    pub macros: Vec<MacroParameter>,
    /// 自动化泳道集合（`BTreeMap`，键为目标）[MODEL-AST-003]。
    ///
    /// JSON 形态是**按键升序的数组**：`serde_json` 的对象键必须是字符串，
    /// 而 [`AutomationTarget`] 是结构化枚举（序列化为对象），无法直接当键。
    /// 详见 `automation_lane_map`。
    ///
    /// **必需** [ADR-0001 D43]：缺键等于静默清空整条音轨的自动化。
    #[serde(with = "automation_lane_map")]
    pub automation_lanes: BTreeMap<AutomationTarget, AutomationLane>,
    /// 时间轴摆放集合（`BTreeMap`，键为摆放身份）[MODEL-AST-003]。
    ///
    /// **必需** [ADR-0001 D43]：缺键等于静默清空整条音轨的所有摆放。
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
            color: None,
            sampler: None,
            preset: None,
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
    ///
    /// `None` ⇒ `false`：**"未待录"只有一种可观测编码**，读侧不必区分
    /// `None` 与 `Some(false)`（写入端也只会产出 `Some(true)` / `None`）。
    ///
    /// ⚠ 本函数**不判轨道种类**：`MIDI` 轨上即便被塞了 `Some(true)`（例如手改
    /// 工程文件），它也照实返回 `true` —— 种类约束属于写路径前置条件
    /// （[`crate::ops::Op::SetTrackArmed`]）与落点解析（只认音频轨），
    /// ⛔ 不在这里做"顺手纠正"的静默改写。
    #[must_use]
    pub fn is_armed(&self) -> bool {
        self.armed.unwrap_or(false)
    }

    /// 这条轨**当前是否已冻结**（[`Self::frozen`] 的解出值，T-FIX-2005087）。
    ///
    /// `None` ⇒ `false`：**"未冻结"只有一种可观测编码**，读侧不必区分
    /// `None` 与 `Some(false)`（写入端也只会产出 `Some(true)` / `None`）。
    ///
    /// ⚠ 本函数**不判轨道种类**：冻结不限轨种（见 [`Self::frozen`]），
    /// 种类语义属于 S2 的渲染旁路，⛔ 不在这里做"顺手纠正"的静默改写。
    #[must_use]
    pub fn is_frozen(&self) -> bool {
        self.frozen.unwrap_or(false)
    }

    /// 校验音轨自身的取值范围（跨实体引用由 [`YebanProjectV1::validate`] 负责）。
    ///
    /// # Errors
    ///
    /// - 音量/声相非有限 → [`ModelError::NonFiniteValue`]；
    /// - 声相越界 → [`ModelError::PanOutOfRange`]；
    /// - 自动化泳道的键与 `lane.target` 不一致，或泳道的目标指向**别的**音轨
    ///   → [`ModelError::AutomationLaneTargetMismatch`]；
    /// - 逐件链组违反规范化形态（见 [`validate_lane_chains`]）→ 对应逐件链错误变体；
    /// - 设备/宏/自动化/摆放非法 → 冒泡对应错误。
    pub fn validate(&self) -> Result<(), ModelError> {
        if !self.volume_db.is_finite() {
            return Err(ModelError::non_finite(
                "track.volume_db",
                f64::from(self.volume_db),
            ));
        }
        if !self.pan.is_finite() {
            return Err(ModelError::non_finite("track.pan", f64::from(self.pan)));
        }
        if !(-1.0..=1.0).contains(&self.pan) {
            return Err(ModelError::PanOutOfRange { value: self.pan });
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
            // 标识合法性由 `Preset::parse` 与 MCP 层的预制解析把关（模型错误枚举
            // 没有通用“字段非法”变体，不在这里新增变体）；轨校验只验快照里的宏。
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
            // 位置规则：泳道必须挂在**它自己的目标所指的那条音轨**上。
            //
            // 依据：[`AutomationTarget::track_id`] 的文档把"泳道在文档里的位置"定义为该目标
            // 自己的音轨。而 `automation_lanes` 的 JSON 形态是**数组**（数组元素的键就是
            // `lane.target`），因此上面那条"键 == 载荷"的比对在**反序列化得到的**文档上
            // 恒真 —— "泳道挂在别的音轨上"这一种自相矛盾只能在这里拦住。
            //
            // 为什么不能放行：唯一求值入口 [`YebanProjectV1::automation_lane`] 只查目标
            // 自己的音轨，因此挂错音轨的泳道**永远读不到**（静默失效）；而按音轨遍历的
            // 消费者（界面投影逐轨读 `automation_lanes`）却会把这条曲线画出来。同一份
            // 文档在两个消费者眼里成为两件事，且没有任何报错 —— 按 [ADR-0001 D43]
            // "让损坏的文件响亮失败"的口径，这是必须拒绝的自相矛盾输入。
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
    ///
    /// # Errors
    ///
    /// `end_tick <= start_tick` → [`ModelError::ZeroDuration`]。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.end_tick <= self.start_tick {
            return Err(ModelError::ZeroDuration);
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
    ///
    /// 这是 Clip 激发矩阵的**唯一**持久化来源：一格 = (场景, 音轨)，格子里的
    /// 片段就是这条摆放指向的片段池条目。空表 = 该场景没有装载任何片段
    /// （旧工程的默认形态；`skip_serializing_if` ⇒ 旧文件逐字节不变）。
    ///
    /// 模型只存**关联**，不复制摆放/片段：摆放仍是 `TrackV3::clips` 里的那一条
    /// （时间轴、长度、静音、take 组都只有一份事实）。跨引用由
    /// [`YebanProjectV1::validate`] 机械检查（轨存在、摆放存在且**确属该轨**、
    /// 片段池条目存在）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub slots: BTreeMap<EntityId, EntityId>,
}

impl SceneV3 {
    /// 校验速度覆盖范围。
    ///
    /// # Errors
    ///
    /// 速度非有限或越出 20.0..=999.0 → [`ModelError::BpmOutOfRange`] /
    /// [`ModelError::NonFiniteValue`]。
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
    ///
    /// 源信号驱动目的节点上动态处理器（压缩器 / 动态 EQ / 噪声门）的检波器，
    /// 源材料**不**进入目的节点的混音。离线渲染器（`#303` 起在 `render.rs` 与 `InsertRuntime`）
    /// 与实时引擎均已接通键输入消费面。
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
    /// 取源节点轨道上含该键的逐件链组的**链前**信号（设计 §6 R4 定案）；
    /// `None` 表示节点级（既有行为，逐位不变）。仅侧链边可带
    /// （[`Self::validate`] 响亮拒绝其它类型带端点）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_lane: Option<u8>,
    /// 侧链边的**目的 lane 键**（逐件＋侧链期 4）：`Some(key)` 表示键只喂
    /// 目的节点轨道上含该键的逐件链组；`None` 表示节点级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_lane: Option<u8>,
}

impl RoutingEdge {
    /// 校验边的数值有限性。
    ///
    /// # Errors
    ///
    /// 增益非有限 → [`ModelError::NonFiniteValue`]。
    pub fn validate(&self) -> Result<(), ModelError> {
        if let Some(gain_db) = self.gain_db
            && !gain_db.is_finite()
        {
            return Err(ModelError::non_finite(
                "routing.edge.gain_db",
                f64::from(gain_db),
            ));
        }
        if (self.source_lane.is_some() || self.dest_lane.is_some())
            && self.kind != RoutingKind::Sidechain
        {
            return Err(ModelError::RoutingLaneEndpointsOnNonSidechain { edge: self.id });
        }
        Ok(())
    }
}

/// 唯一声学路由真理源 [MODEL-AST-004, ROAD-M1-002]。
///
/// ## 内存形态 vs 序列化形态（有意不同，且都有规范依据）
///
/// - **内存**：`edges` 是 `BTreeMap<EntityId, RoutingEdge>` —— 红线 4
///   [MODEL-AST-003] 要求持久化 AST 实体集合必须是 `BTreeMap`；
/// - **JSON**：`edges` 必须是**数组** —— `schemas/project.schema.json`
///   把 `routing_graph.edges` 声明为 `array`。
///
/// 因此这里手写 `Serialize`/`Deserialize`：序列化时按键升序把 `BTreeMap`
/// 展开为数组，反序列化时收拢回 `BTreeMap`。**两个要求同时被满足**，
/// 且数组顺序是确定的（键升序），不会出现"同一工程两次导出字节不同"。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingGraph {
    /// 参与路由的节点身份列表（音轨/总线）。**恒按字典序** [MODEL-AST-003]：
    /// 装载时由 [`Self::sort_nodes`] 强制（见 [`Deserialize`] 实现），
    /// 运维操作（`AddRoutingNode` 的二分插入）只在已然有序时成立。
    pub nodes: Vec<EntityId>,
    /// 路由边集合，键为边身份。
    pub edges: BTreeMap<EntityId, RoutingEdge>,
}

impl RoutingGraph {
    /// 把 `nodes` 排到字典序，返回**是否改动了顺序**。
    ///
    /// 「恒有序」是 [MODEL-AST-003] 的不变量：`AddRoutingNode` 用
    /// `partition_point` 二分插入，只在列表已然有序时成立；其逆操作
    /// （撤销 `RemoveRoutingNode` ＝ 再插入）在未排序列表上会把节点放
    /// 到无意义的位置 ⇒ 整表被重排。因此装载路径必须先把列表排好。
    ///
    /// 返回值是给装载层的**留痕**依据：改动过顺序 ⇒ 装载层必须记下
    /// （见 `read_project_container` 的 `load_notes`），⛔ 不许静默改序。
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

    /// 沿给定音频边集**反向**可达的节点集（含起点自身）。
    #[must_use]
    pub fn reachable_reverse(
        edges: &[(EntityId, EntityId)],
        start: EntityId,
    ) -> BTreeSet<EntityId> {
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

    /// 沿给定音频边集**正向**可达的节点集（含起点自身）。
    #[must_use]
    pub fn reachable_forward(
        edges: &[(EntityId, EntityId)],
        start: EntityId,
    ) -> BTreeSet<EntityId> {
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

    /// 校验图自洽性。
    ///
    /// 检查项：节点列表无重复；每条边的键与 `id` 一致；边的两端节点都存在；
    /// 每条边的增益有限；**音频子图无环**（`Sidechain` 键输入边不参与）。
    ///
    /// # Errors
    ///
    /// 违反上述任一条件即返回对应的 [`ModelError`]。
    pub fn validate(&self) -> Result<(), ModelError> {
        let mut seen: BTreeSet<EntityId> = BTreeSet::new();
        for node in &self.nodes {
            if !seen.insert(*node) {
                return Err(ModelError::duplicate_entity_id(*node));
            }
        }
        for (key, edge) in &self.edges {
            if *key != edge.id {
                return Err(ModelError::entity_key_mismatch(*key, edge.id));
            }
            for endpoint in [edge.source_node, edge.destination_node] {
                if !seen.contains(&endpoint) {
                    return Err(ModelError::routing_node_not_found(endpoint));
                }
            }
            edge.validate()?;
        }
        self.validate_acyclic()
    }

    /// 只校验**音频路由子图无环**。
    ///
    /// `TrackToBus` / `BusToMaster` / `SendToAux` 是音频连接；`Sidechain`
    /// 是键输入，⛔ 不是音频连接，因此不参与判环。合法无环图逐位不变：
    /// 本方法只读，返回 `Ok(())` 时调用方文档一个字节都不改。
    ///
    /// # Errors
    ///
    /// 成环时返回 [`ModelError::RoutingCycle`]，`path` 是首尾闭合的节点路径。
    pub fn validate_acyclic(&self) -> Result<(), ModelError> {
        if let Some(path) = self.audio_cycle_path() {
            return Err(ModelError::RoutingCycle { path });
        }
        Ok(())
    }

    /// 找一条音频路由环（闭合路径，首尾同一节点）。
    ///
    /// 遍历顺序由 `nodes` 字典序与 `edges` 键序共同固定 ⇒ 同一张图每次报告
    /// 同一条环，便于回执与回归逐字比较。用显式栈而非递归，避免不可信文档
    /// 用超深图把校验路径打爆。
    fn audio_cycle_path(&self) -> Option<Vec<EntityId>> {
        let mut adjacency: BTreeMap<EntityId, Vec<EntityId>> =
            self.nodes.iter().map(|node| (*node, Vec::new())).collect();
        for edge in self.edges.values() {
            if edge.kind == RoutingKind::Sidechain {
                continue;
            }
            adjacency
                .entry(edge.source_node)
                .or_default()
                .push(edge.destination_node);
        }

        // 0 = 未访问，1 = 在当前栈上，2 = 已完成。
        let mut state: BTreeMap<EntityId, u8> = BTreeMap::new();
        for start in &self.nodes {
            if state.get(start).copied().unwrap_or(0) != 0 {
                continue;
            }
            let mut stack: Vec<(EntityId, usize)> = vec![(*start, 0)];
            let mut positions: BTreeMap<EntityId, usize> = BTreeMap::new();
            let mut path: Vec<EntityId> = Vec::new();
            state.insert(*start, 1);
            positions.insert(*start, 0);
            path.push(*start);

            while !stack.is_empty() {
                let frame = stack.len() - 1;
                let (node, next_index) = stack[frame];
                let neighbors = adjacency.get(&node).map_or(&[][..], Vec::as_slice);
                if next_index >= neighbors.len() {
                    state.insert(node, 2);
                    positions.remove(&node);
                    path.pop();
                    stack.pop();
                    continue;
                }
                stack[frame].1 += 1;
                let next = neighbors[next_index];
                match state.get(&next).copied().unwrap_or(0) {
                    0 => {
                        state.insert(next, 1);
                        positions.insert(next, path.len());
                        path.push(next);
                        stack.push((next, 0));
                    }
                    1 => {
                        let &cycle_start = some_or_continue!(positions.get(&next));
                        let mut cycle = path[cycle_start..].to_vec();
                        cycle.push(next);
                        return Some(cycle);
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

impl<'de> Deserialize<'de> for RoutingGraph {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let json = RoutingGraphJson::deserialize(deserializer)?;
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
        // ⭐ 装载强制 [MODEL-AST-003]：`nodes` 恒有序（见 [`Self::sort_nodes`]）。
        //    与上面 edges 收拢 `BTreeMap` 同类：装载是唯一能对所有入口
        //    （容器／纯 JSON／历史）一并强制的层。改序的**留痕**在容器层
        //    （`read_project_container` 探针比对原始字节后记 `load_notes`）；
        //    本层只负责强制，不负责报告。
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
    ///
    /// T-FIX-742：摆放的 `source_start_samples` 越界要靠它判。`Option` +
    /// `serde(default)` + `skip_serializing_if` 与 D43 对 `Option<T>` 的豁免同一条口径 ⇒
    /// 旧工程逐字节不变，缺字段照常载入（⛔ 不因为派生长度缺失就拒载）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u64>,
    /// 素材的**采样率**（Hz；`None` = 未知）。与 [`Self::frames`] 同一条 D43 豁免。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
}

/// 顶层工程文档：唯一权威持久化结构 [MODEL-AST-002]。
///
/// 字段与 `schemas/project.schema.json` 的对应关系：
/// 必填键全部为直接字段；`tracks`/`clip_pool` 是 `BTreeMap`（JSON 对象）；
/// `routing_graph` 见 [`RoutingGraph`]。
///
/// **没有顶层 `sample_rate`**：采样率唯一来源是 `audio_config.sample_rate`。
///
/// ## 反序列化严格性 [ADR-0001 D43]
///
/// 顶层每一个键都**必需**：本写入器总是写出全部顶层键，因此"缺键"不可能来自本写入器
/// —— 它只可能来自被截断或异源的文件，必须**响亮失败**而不是被默认值悄悄补全。
/// 唯一例外是 [`YebanProjectV1::author`]（自由文本注记，空串即"未署名"，
/// 是**语义**默认而非兼容），以及工程级 [`YebanProjectV1::license`] /
/// [`YebanProjectV1::attribution`]（可选、缺省不写出；旧工程读取后按 `None` 载入，
/// 重新序列化时逐字节不变）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct YebanProjectV1 {
    /// 文档 schema 版本（本写入器产出 [`SCHEMA_VERSION`] = 1）。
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
    ///
    /// `#[serde(default)]` 是**语义** [ADR-0001 D43]: 署名是自由文本注记, 空串是
    /// "未署名"的确定编码, 不参与任何工程行为。
    #[serde(default)]
    pub author: String,
    /// 工程级许可证（可选；例如 `GPL-3.0-only`）。
    ///
    /// `None` = 旧工程/未声明；缺省不写出，保证旧工程重新序列化逐字节不变。
    /// ⚠ 这是**工程/模板**级许可，不是 `AssetMetadata.license`（资产级）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// 工程级署名（可选；清单 author 的 sentence case 形式）。
    ///
    /// 与 [`Self::author`] 的区别：`author` 是旧字段/自由文本注记；本字段用于
    /// 工程或模板的**许可归属**，缺省不写出，旧工程字节不变。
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
    ///
    /// **必需** [ADR-0001 D43]：它决定 `probability` 的触发判定，缺字段会让同一份乐谱
    /// 在"默认种子"下静默换一套触发结果 —— 这是听得出、读文件时看不见的行为漂移。
    pub rng_seed: u64,
    /// 工程元数据。
    ///
    /// **必需** [ADR-0001 D43]：整个子结构都不许被默认值顶替（否则创建/修改时间会被
    /// 伪造成 1970）。
    pub metadata: ProjectMetadata,
    /// 传输控制配置。
    ///
    /// **必需** [ADR-0001 D43]：走带/录音配置必须被显式陈述（见 [`TransportConfig`]）。
    pub transport: TransportConfig,
    /// 通用播放标记点（按 tick 升序）。
    ///
    /// `#[serde(default, skip_serializing_if = "Vec::is_empty")]` ⇒ 空表不写出，
    /// 旧工程逐字节不变；第一次添加标记时才物化该键。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<PlaybackMarker>,
    /// 曲式段落集合。
    ///
    /// **必需** [ADR-0001 D43]：缺键等于静默清空全部段落。
    pub sections: BTreeMap<EntityId, SectionV3>,
    /// 音轨集合 [MODEL-AST-003]。
    ///
    /// **必需** [ADR-0001 D43]：契约（`schemas/project.schema.json`）早已把 `tracks`
    /// 列为 required，此前的 `#[serde(default)]` 让实现**静默违反自己的契约**；
    /// 而且缺键等于静默清空整首曲子的音轨。
    pub tracks: BTreeMap<EntityId, TrackV3>,
    /// 轨道**显示顺序**：非主总线轨道的身份，按用户看到的上下顺序排列。
    ///
    /// 顺序载体（2026-11-07 夜半 UI 轨道交互修复线，二选一的裁决）：
    /// (i) 本字段（顶层 `Vec<EntityId>`）胜过 (ii) `TrackV3` 上加 `order` 字段。
    /// 理由三条：① 改动面最小 —— 顺序只住一处，投影只改两处顺序敏感点
    /// （`bridge::track_rows_with_layout` 与 `ViewState::from_project…` 的轨道循环）；
    /// ② 旧工程逐位不变 —— 空表不写出（见下），未移动过的工程渲染逐位相同；
    /// ③ 确定性不破 —— 顺序是**显式**的 `Vec`（不是 `HashMap`），`BTreeMap` 的
    /// 身份升序仍是"没有显式顺序时"的唯一回退。
    ///
    /// `#[serde(default, skip_serializing_if = "Vec::is_empty")]` 与
    /// `embedded_samples` 同一条 skip discipline ⇒ **空表不写出**：旧工程逐字节不动，
    /// 只读打开旧工程、渲染旧工程输出逐位不变。第一次移动轨道时物化整表
    /// （见 [`YebanProjectV1::move_track`]）。
    ///
    /// 语义：
    /// - 空表 = 没有显式顺序 ⇒ 显示顺序 = `tracks` 的 `BTreeMap` 身份升序
    ///   （与 `MoveTrack` 出现之前逐位相同）；
    /// - 非空表 = 显式顺序：表中**存在且非主总线**的身份按表序排在前面，
    ///   表中**缺失**的轨道（旧文件 / 手改文件）按身份升序追加在后面 ——
    ///   投影**永不丢轨**（见 [`YebanProjectV1::display_track_ids`]）；
    /// - 表里只应有非主总线身份：主总线身份若在表里，投影忽略它
    ///   （`validate` 不为此拒收整个工程 —— 手改文件仍能打开）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub track_order: Vec<EntityId>,
    /// 多 take / comp 组表：**键 = 摆放身份**，一条摆放至多一组。
    ///
    /// `#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]` 与
    /// track_order / embedded_samples 同一条 skip discipline ⇒ **空表不写出**：
    /// 没有 take 组的旧工程逐字节不动，装载与渲染逐位不变。
    ///
    /// 不变量由 YebanProjectV1::validate 机械检查（见 TakeGroup 的文档）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub take_groups: BTreeMap<EntityId, TakeGroup>,
    /// 主总线音轨身份。
    ///
    /// **必需** [ADR-0001 D43]：这是唯一声学出口的身份，缺字段会静默退化成 nil。
    pub master_bus_track_id: EntityId,
    /// 唯一声学路由真理源 [MODEL-AST-004]。
    ///
    /// **必需** [ADR-0001 D43]：契约已列为 required；缺键等于静默清空全部路由。
    pub routing_graph: RoutingGraph,
    /// 场景集合。
    ///
    /// **必需** [ADR-0001 D43]：缺键等于静默清空全部场景。
    pub scenes: BTreeMap<EntityId, SceneV3>,
    /// 片段池。
    ///
    /// **必需** [ADR-0001 D43]：契约已列为 required；缺键等于静默清空整个片段池。
    pub clip_pool: BTreeMap<EntityId, ClipPoolEntry>,
    /// 资产索引（键为内容哈希）。
    ///
    /// **必需** [ADR-0001 D43]：缺键等于静默丢掉整份资产索引。
    pub assets: BTreeMap<AssetHash, AssetMetadata>,
    /// 内嵌采样映射表：渲染根相对路径 → 资产 SHA-256（64 位小写十六进制）。
    ///
    /// 键是**解析后**路径：`.sfz` 文件本身取绑定 `path` 原样；样本取以绑定 `path`
    /// 所在目录为基、按 `sample=` 解析规则拼接后的渲染根相对路径（`sample_path()`
    /// 的原串，含 `default_path=` 前缀）。SFZ 文本与样本字节本身住在会话 CAS 池
    /// （容器 `assets/{sha256}` 条目），本表是唯一的索引 —— 渲染侧先查本表，
    /// 命中则从 CAS 取字节，⛔ 不读盘；未命中则走盘上路径（旧工程回退）。
    ///
    /// `#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]` 与
    /// `sampler: None` 同一条 skip discipline ⇒ **空表不写出**：旧工程逐字节不动，
    /// 只读打开旧工程、渲染旧工程输出逐位不变。重新保存旧工程会按新默认填入本表
    ///（Wang 要的新行为），但打开与渲染行为不变 —— 两句分开，不许混淆。
    ///
    /// 边界：`#include` 的 SFZ 不进本表（保存时跳过该轨内嵌，渲染走盘上）；
    /// CC 触发的区域只算音符触发（`DemandLoadFilter::wants` 的音符命中是触发条件，
    /// CC 泳道只作门控过滤）；内建静音 `sample=*silence` 不是文件，⛔ 不进本表。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub embedded_samples: BTreeMap<String, String>,
    /// 歌词时间轴：按 `start_tick` 严格升序的一行词（[`crate::lyrics::LyricLine`]）。
    ///
    /// 一行 = 一个 LRC 行（起始 tick + 整行文本），不是音符级的音节：
    /// `MidiNote::syllable` 是单个音节（SVS 对齐输入），行边界只存在于这里。
    ///
    /// `#[serde(default, skip_serializing_if = "Vec::is_empty")]` 与 `track_order` /
    /// `embedded_samples` 同一条 skip discipline ⇒ **空表不写出**：旧工程逐字节不动，
    /// 只读打开旧工程、渲染旧工程输出逐位不变。缺键/空表 = 没有歌词时间轴。
    ///
    /// 不变量由 [`crate::lyrics::validate_lyrics`] 在 [`Self::validate`] 里机械检查：
    /// 行文本非空、`start_tick` 严格升序。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lyrics: Vec<crate::lyrics::LyricLine>,
    /// 同 `schema_version` 的未知顶层字段（来自未升 schema 的更新写入器 / 手改文件）。
    ///
    /// `#[serde(flatten)]` 让 serde 把未识别的顶层键原样收进这里。修复前它们被静默
    /// 丢弃，再次保存即永久丢失（ISS-MX332OKV-A70CC3）；修复后：
    /// - 装载时由 `read_project_container` 把数量与键名记进 [`ProjectArchive::load_notes`]
    ///   （「默认不能静默」——调用方打开工程即可看见）；
    /// - `skip_serializing_if = "BTreeMap::is_empty"` 让空表不写出（旧工程逐字节不变），
    ///   非空时未知字段**原样回写**，因此不再“保存后不可恢复”。
    ///
    /// `BTreeMap` 保证键序确定（[MODEL-AST-003]）；值为 `serde_json::Value`，不解释其内容。
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub unknown_fields: BTreeMap<String, serde_json::Value>,
}

impl YebanProjectV1 {
    /// 从 `from_tick` 出发的下一个标记点（`tick` 严格大于当前位置）。
    ///
    /// 不环绕：到末尾后返回 `None`，由调用方决定停在末尾还是回到开头。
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
            schema_version: SCHEMA_VERSION,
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
            unknown_fields: BTreeMap::new(),
        }
    }
}

/// 当前 UNIX 毫秒 —— **创建时刻**的唯一取值器（任务单 `#215`）。
///
/// 模型层自身**不**调用它：取时钟是调用方（`yeban-app` 的"新建工程" /
/// `yeban-mcp` 的 `create: true`）在"创建那一刻"做、且只做一次的事；之后时刻就住在
/// [`ProjectMetadata::created_at_unix_ms`] 里。放在模型里只是为了让 app 与 MCP 有
/// **同一份**实现，而不是各抄一段 `SystemTime::now()`（第二份真相源）。
///
/// 溢出与时钟倒退都夹到 `0` / `u64::MAX`，**不 panic**。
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
    ///
    /// 主总线独奏按 Logic Pro 口径**不参与** `any_solo`：主总线没有自己的音源
    /// （它就是母带本身），把它算进 `any_solo` 会让所有非 solo/非 solo_safe 轨
    /// 一起变静音，而主总线自身又不产生任何可听的轨素材 ⇒ 用户只得到无声。
    /// 因此所有"全工程扫 solo"的调用点都必须走这一处，⛔ 各自再写一遍过滤。
    #[must_use]
    pub fn any_solo_excluding_master(&self) -> bool {
        self.tracks
            .values()
            .any(|track| track.id != self.master_bus_track_id && track.solo)
    }

    /// 把 `bpm` ＋ `tempo_map` 投影成播放/渲染用的时间基准（`#339`）。
    ///
    /// 空映射 ⇒ [`TempoMap::is_constant`](crate::time_math::TempoMap::is_constant)
    /// 为真，换算与 [`crate::time_math::ticks_to_frames`] **逐位相同** —— 无变速
    /// 工程的样本一个都不变。映射点直接克隆（`BTreeMap` ⇒ 顺序确定
    /// [MODEL-AST-003]），本方法不做任何校验（工程已由
    /// [`Self::validate`] 拒绝 tick 0 / 非有限 / 越界的速度点）。
    #[must_use]
    pub fn tempo(&self) -> crate::time_math::TempoMap {
        crate::time_math::TempoMap::new(self.bpm, self.tempo_map.clone())
    }

    /// 把一个**新建**工程的创建时刻写进元数据 —— 全仓**唯一**的写入口（`#215`）。
    ///
    /// 只由"创建"这一刻调用一次：内置样本落成新工程（GUI 的新建按钮 / CLI 的
    /// `--project-sample` / `--save-as`）与 MCP 的 `yeban_open_project {create: true}`
    /// 把 [`now_unix_ms`] 取一次传进来。
    ///
    /// ⛔ **打开与保存不调用它**：旧文件里 `created_at_unix_ms == 0`（"未知"）是它
    /// 自己的历史；打开/保存时补写会改变旧文件的字节，破坏"打开 → 保存"的字节稳定性。
    /// 也⛔ 不写 `modified_at_unix_ms`：那是"保存时刷新修改时刻"的**另一条**裁决，
    /// 同样会改旧文件字节，不在本单范围内。
    pub fn record_creation_time(&mut self, now_unix_ms: u64) {
        self.metadata.created_at_unix_ms = now_unix_ms;
    }

    /// 版本门：判断本文档能否被本读取器安全读取 [ROAD-M1-001, RSK-16]。
    ///
    /// 规则（拒绝而不是猜测）：
    /// 0. `schema_version < MIN_SCHEMA_VERSION` → [`ModelError::SchemaVersionTooOld`]；
    /// 1. `schema_version > READER_SCHEMA_VERSION` → [`ModelError::SchemaVersionTooNew`]；
    /// 2. `min_reader_version > READER_SCHEMA_VERSION` → [`ModelError::ReaderTooOld`]。
    ///
    /// # Errors
    ///
    /// 上述三条之一成立时返回对应错误。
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

    /// 结构校验：全部数值范围与跨实体引用自洽性。
    ///
    /// 校验项（越界即 `Err`，绝不 panic —— 文档来自磁盘/归档，属不可信输入）：
    /// 顶层 `bpm`、拍号、主总线音轨存在且类型正确、集合键与实体 `id` 一致、
    /// `folder_id` 有指向、音轨/片段/资产/路由图各自合法、
    /// 摆放引用的片段存在于片段池。
    ///
    /// 另有一条**跨集合**一致性（本判据的下半部分）：
    /// [`RoutingGraph::nodes`](RoutingGraph::nodes) 必须够得着唯一声学出口 ——
    /// 有音轨时 [`YebanProjectV1::master_bus_track_id`] 必须在 `nodes` 里；
    /// 没有音轨时主总线身份必须是 nil 且 `nodes` 必须为空
    /// （空工程里任何节点身份都悬空）。理由见 `validate` 函数体内那段注释。
    ///
    /// # Errors
    ///
    /// 违反上述任一条件即返回对应的 [`ModelError`]。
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
            ts.validate()?;
        }
        if let Some(ref ks) = self.key_signature {
            ks.validate()?;
        }
        crate::lyrics::validate_lyrics(&self.lyrics)?;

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
        }

        for (key, track) in &self.tracks {
            if *key != track.id {
                return Err(ModelError::entity_key_mismatch(*key, track.id));
            }
            track.validate()?;
            if let Some(folder_id) = track.folder_id
                && !self.tracks.contains_key(&folder_id)
            {
                return Err(ModelError::track_not_found(folder_id));
            }
            for placement in track.clips.values() {
                if !self.clip_pool.contains_key(&placement.clip_id) {
                    return Err(ModelError::clip_not_found(placement.clip_id));
                }
                // T-FIX-443：MIDI 片段没有音频采样 ⇒ fade 字段只能是静默 no-op，
                // 装载时就响亮拒绝（要么删字段，要么换成音频片段）。
                if matches!(
                    self.clip_pool
                        .get(&placement.clip_id)
                        .map(|entry| &entry.content),
                    Some(ClipContent::Midi { .. })
                ) && (placement.fade_in_ticks.is_some() || placement.fade_out_ticks.is_some())
                {
                    return Err(ModelError::ClipFadeOnMidiPlacement {
                        placement: placement.id,
                    });
                }
                // T-FIX-2005297：循环展开的每遍起点按 base tick 计算，弹性变换只缩放
                // 单遍长度 ⇒ 遍与遍之间会出现空档/重叠。模型层直接拒收这种组合，
                // ⛔ 不让引擎/离线/渲染腿在装载后静默丢弃。
                if placement.loop_repeat().is_some()
                    && self
                        .clip_pool
                        .get(&placement.clip_id)
                        .and_then(|entry| entry.content.audio_transform())
                        .is_some_and(|transform| !transform.is_identity())
                {
                    return Err(ModelError::AudioClipTransformOnLoopingPlacement {
                        placement: placement.id,
                    });
                }
            }
        }

        // 多 take / comp 组（键 = 摆放身份）：每条不变量都响亮拒收，不静默忽略。
        if !self.take_groups.is_empty() {
            // 键是摆放身份 ⇒ 两条轨各有一条同 id 摆放时 take 组指哪一条都说不清。
            let mut owners: BTreeMap<EntityId, usize> = BTreeMap::new();
            for track in self.tracks.values() {
                for placement in track.clips.values() {
                    if self.take_groups.contains_key(&placement.id) {
                        *owners.entry(placement.id).or_insert(0) += 1;
                    }
                }
            }
            for (placement_id, group) in &self.take_groups {
                if group.id != *placement_id {
                    return Err(ModelError::entity_key_mismatch(*placement_id, group.id));
                }
                match owners.get(placement_id).copied().unwrap_or(0) {
                    0 => {
                        return Err(ModelError::TakeGroupOrphan {
                            placement: *placement_id,
                        });
                    }
                    1 => {}
                    _ => return Err(ModelError::duplicate_entity_id(*placement_id)),
                }
                let placement = self
                    .tracks
                    .values()
                    .find_map(|track| track.clips.get(placement_id))
                    .copied()
                    .ok_or(ModelError::TakeGroupOrphan {
                        placement: *placement_id,
                    })?;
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

        // `folder_id` 是**单出边**父子关系（每条轨至多一个父）：存在性由上面的
        // 循环钉住，这里补**无环**。判定从字典序最小的轨道起沿父链走；遇到
        // 当前链上的节点即截出闭合路径。合法父子森林逐位不变（只读校验）。
        if let Some(path) = self.folder_cycle_path() {
            return Err(ModelError::FolderCycle { path });
        }

        // 显式轨道顺序：重复身份 / 不存在的身份 ⇒ 整个工程拒收（与键与实体不一致同档）。
        // 缺失的身份**不**拒收（投影按身份升序追加，⛔ 永不丢轨）；主总线身份在表里
        // 也不拒收（投影忽略它，手改文件仍能打开）。
        {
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
            // Session 插槽的跨引用：`track` 必须存在，`placement` 必须**住在**
            // 这条轨上，且它指向的片段池条目存在。三件事任一不成立都响亮拒收：
            // 一个指向别人轨的摆放会让"格子里是哪条片段"在 UI 与播放器之间
            // 变成两套答案；一个悬空摆放会让格子永远点不出声音。
            for (track_id, placement_id) in &scene.slots {
                let track = some_or_return!(
                    self.tracks.get(track_id),
                    Err(ModelError::track_not_found(*track_id))
                );
                let Some(placement) = track.clips.get(placement_id) else {
                    // 摆放存在但不在本轨：给出**专门**的错误，而不是含混的
                    // `ClipPlacementNotFound`（那种说法会让人去全工程找一条其实
                    // 存在的摆放）。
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

        // 主总线必须**够得着**：把主总线身份放进 `routing_graph.nodes`
        // [MODEL-AST-004, ROAD-M1-002]。
        //
        // `RoutingGraph` 是唯一声学真理源，而"主总线是唯一声学出口"这件事只有
        // 主总线出现在节点集合里才成立：图的下游消费者（`yeban-engine` 的
        // `PdcPlan::compute`）以"主总线在 `nodes` 里"为**前置条件**，不满足就直接
        // 报 `PdcError::UnknownMaster`，一个块都不渲染。在本条判据出现之前，
        // 模型对"有音轨、但主总线不在 `nodes` 里"的文档**照单全收**（`validate()`
        // 返回 `Ok`）—— 模型说合法、引擎说不可渲染，同一份文档在两个消费者眼里
        // 是两件事，且读文件时看不见。按 [ADR-0001 D43] 的"让损坏的文件响亮失败"
        // 口径，这是必须拒绝的自相矛盾输入。
        //
        // 空工程一侧是它的对偶：没有音轨时主总线身份必须是 nil（上面那条
        // `TrackNotFound` 已经管住），此时**任何**节点身份都不可能对应一份存在的
        // 音轨，因此 `nodes` 必须为空。默认工程恰好取这一支。
        //
        // 错误码复用 `RoutingNodeNotFound`（主总线身份就是它在图里该有的那一个
        // 节点身份），理由与 `line/model-automation` 的 N5 相同：新增 `ModelError`
        // 变体会牵动 `yeban-mcp` 的 `code_for_model` 穷举 match 与契约码表，
        // 那是**另一条线**的范围。
        if self.tracks.is_empty() {
            if let Some(node) = self.routing_graph.nodes.first() {
                return Err(ModelError::routing_node_not_found(*node));
            }
        } else if !self.routing_graph.nodes.contains(&self.master_bus_track_id) {
            return Err(ModelError::routing_node_not_found(self.master_bus_track_id));
        }
        Ok(())
    }

    /// 找一条 `folder_id` 父链环（闭合路径，首尾同一轨道）。
    ///
    /// 从 `tracks` 的字典序起点逐个走父链，已走完的链整体标记完成 ⇒ 每条轨
    /// 至多进一次路径，整体 O(n log n)。只读，不改文档。
    fn folder_cycle_path(&self) -> Option<Vec<EntityId>> {
        let parents: BTreeMap<EntityId, Option<EntityId>> = self
            .tracks
            .iter()
            .map(|(id, track)| (*id, track.folder_id))
            .collect();
        Self::cycle_in_parent_map(&parents)
    }

    /// 在**尚未落盘**的新增轨道上做同一个判环（`Op::AddTrack` 的前置条件）。
    ///
    /// 候选轨道可以自指，也可以把既有轨道的悬空 `folder_id` 接成环；两者都
    /// 必须在操作落盘前拒绝。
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
    ///
    /// 载荷先经 [`TrackV3::validate`]（与 [`Op::AddTrack`](crate::ops::Op::AddTrack)
    /// 同一把尺子，也与同族的 [`YebanProjectV1::insert_note`] 对称）：直接落进文档的
    /// 外部数值 —— 音量、声相、宏位置、自动化点值 —— 必须在**入口**就被判定，
    /// 否则文档会先被污染、再由 [`YebanProjectV1::validate`] 在别处报错（类别 1）。
    ///
    /// # Errors
    ///
    /// - 音轨自身非法 → 冒泡 [`TrackV3::validate`] 的错误（含非有限数值）；
    /// - `track.id` 已存在 → [`ModelError::DuplicateEntityId`]。
    pub fn insert_track(&mut self, track: TrackV3) -> Result<(), ModelError> {
        self.insert_track_at(track, None)
    }

    /// 插入音轨，并可选地将其放入指定显示顺序下标（`0..=当前显示轨数`）。
    ///
    /// - `index == None`：显式顺序在场时追加到表尾（主总线永不进表），否则沿用默认身份升序；
    /// - `index == Some(idx)`：对非主总线轨，先物化当前显示顺序并按 `idx` 插入，
    ///   再经 [`Self::normalize_track_order`] 归正（与 [`Self::move_track`] 同口径）。
    ///
    /// # Errors
    ///
    /// - 音轨自身非法 → 冒泡 [`TrackV3::validate`] 的错误（含非有限数值）；
    /// - `track.id` 已存在 → [`ModelError::DuplicateEntityId`]。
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
    /// 路由身份与全部入/出边。
    ///
    /// 返回 `(节点是否在图里, 端点命中该轨的边)`；边按 `edges` 的键序给出，
    /// 因此同一份工程每次得到的载荷逐位相同。T-FIX-2005376：`remove_track`
    /// 原子收走这些内容，撤销必须靠这份快照原样放回。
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

    /// 移除音轨并返回它（撤销需要 `previous_track` 与可选 `previous_index` 载荷）。
    ///
    /// # Errors
    ///
    /// 音轨不存在 → [`ModelError::TrackNotFound`]。
    pub fn remove_track(&mut self, id: &EntityId) -> Result<TrackV3, ModelError> {
        if !self.tracks.contains_key(id) {
            return Err(ModelError::track_not_found(*id));
        }
        self.track_order.retain(|candidate| candidate != id);
        let removed = self.tracks.remove(id).expect("刚才已确认音轨存在");
        // ⭐ T-FIX-2005376：删轨必须原子地收走它在路由图里的身份与**全部入/出边**。
        // 只删 `tracks` 会留下悬空节点/边：`RoutingGraph::validate()` 与
        // `RenderPlan::compile` 都会以 `RoutingNodeNotFound` 拒绝，导出 WAV 因此失败。
        self.routing_graph
            .edges
            .retain(|_, edge| edge.source_node != *id && edge.destination_node != *id);
        self.routing_graph.nodes.retain(|node| node != id);
        // ⭐ T-FIX-2004761（返工 T-FIX-822）：删除轨就是删掉它在每个场景行里的
        // 槽位：留着指向已删轨的槽位会让下一次 `validate()` 拒收整份文档。
        for scene in self.scenes.values_mut() {
            scene.slots.remove(id);
        }
        self.normalize_track_order();
        Ok(removed)
    }

    /// 非主总线轨道的**显示顺序**（身份列表）。
    ///
    /// 空表 ⇒ `BTreeMap` 身份升序（与 `MoveTrack` 出现之前逐位相同）；
    /// 非空表 ⇒ 表序在前、表中缺失的轨道按身份升序追加在后（⛔ 永不丢轨）；
    /// 主总线身份 ⇒ 恒被排除（它有固定角色，不参与显示顺序）。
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
        let mut ordered: Vec<EntityId> = Vec::with_capacity(self.tracks.len());
        for id in &self.track_order {
            if *id == self.master_bus_track_id {
                continue;
            }
            if self.tracks.contains_key(id) && !ordered.contains(id) {
                ordered.push(*id);
            }
        }
        for track in self.tracks.values() {
            if track.id != self.master_bus_track_id && !ordered.contains(&track.id) {
                ordered.push(track.id);
            }
        }
        ordered
    }

    /// 把一轨移到显示顺序的 `new_index` 处（`0..显示轨数`）。
    ///
    /// 调用方（[`crate::ops::Op::MoveTrack`] 的前置条件）保证：轨道存在且非主总线、
    /// `new_index` 在界内、且确实换了位置。本函数只做物化 + 搬移，⛔ 不再校验
    /// （与 `insert_track` / `remove_track` 的分工同款：校验在 `Op` 层）。
    ///
    /// 首次调用时物化整表（当前显示顺序原样写入 `track_order`），之后只搬一项。
    pub fn move_track(&mut self, track_id: &EntityId, new_index: usize) {
        // 表空、或表里没有这一轨（手改文件）⇒ 先物化整张显示顺序（缺失轨已追加在后）。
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
    ///
    /// 显示顺序一位不变，但可逆操作（`MoveTrack`、`RemoveTrack` + 撤销）能精确还原。
    fn normalize_track_order(&mut self) {
        if self.track_order.is_empty() {
            return;
        }
        let default: Vec<EntityId> = self
            .tracks
            .values()
            .filter(|track| track.id != self.master_bus_track_id)
            .map(|track| track.id)
            .collect();
        if self.track_order == default {
            self.track_order.clear();
        }
    }

    /// 只读访问音轨。
    ///
    /// # Errors
    ///
    /// 音轨不存在 → [`ModelError::TrackNotFound`]。
    pub fn track(&self, id: &EntityId) -> Result<&TrackV3, ModelError> {
        self.tracks.get(id).ok_or(ModelError::track_not_found(*id))
    }

    /// 可变访问音轨。
    ///
    /// # Errors
    ///
    /// 音轨不存在 → [`ModelError::TrackNotFound`]。
    pub fn track_mut(&mut self, id: &EntityId) -> Result<&mut TrackV3, ModelError> {
        self.tracks
            .get_mut(id)
            .ok_or(ModelError::track_not_found(*id))
    }

    /// 追加片段池条目；身份重复即拒绝。
    ///
    /// 载荷先经 [`ClipContent::validate`]（与 [`Op::AddClip`](crate::ops::Op::AddClip)
    /// 同一把尺子）：音频片段的 `gain_db` 与 MIDI 音符的 `probability` 都是外部数值，
    /// 落在入口之外检查会让文档先被污染（类别 1）。
    ///
    /// # Errors
    ///
    /// - 内容非法 → 冒泡 [`ClipContent::validate`] 的错误（含非有限数值）；
    /// - `entry.id` 已存在 → [`ModelError::DuplicateEntityId`]。
    pub fn insert_clip(&mut self, entry: ClipPoolEntry) -> Result<(), ModelError> {
        entry.content.validate()?;
        if self.clip_pool.contains_key(&entry.id) {
            return Err(ModelError::duplicate_entity_id(entry.id));
        }
        self.clip_pool.insert(entry.id, entry);
        Ok(())
    }

    /// 移除片段池条目并返回它。
    ///
    /// # Errors
    ///
    /// 片段不存在 → [`ModelError::ClipNotFound`]。
    pub fn remove_clip(&mut self, id: &EntityId) -> Result<ClipPoolEntry, ModelError> {
        let removed = self
            .clip_pool
            .remove(id)
            .ok_or(ModelError::clip_not_found(*id))?;
        // ⭐ T-FIX-2004761（返工 T-FIX-822）：从片段池删一条 = 所有槽位里对它的
        // 引用一起清掉（同 `remove_track` 的删除即清理口径），否则槽位会悬空。
        // 槽位值是**摆放**身份：按槽位的轨查摆放，再看它指向的片段池条目；
        // 摆放已悬空的槽位不在这里修（那是既有的悬空，本单不偷偷扩大口径）。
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
    ///
    /// # Errors
    ///
    /// 片段不存在 → [`ModelError::ClipNotFound`]。
    pub fn clip_mut(&mut self, id: &EntityId) -> Result<&mut ClipPoolEntry, ModelError> {
        self.clip_pool
            .get_mut(id)
            .ok_or(ModelError::clip_not_found(*id))
    }

    /// 在指定片段中插入音符；`clip_id` 必须存在且必须是 MIDI 片段。
    ///
    /// # Errors
    ///
    /// - 片段不存在 → [`ModelError::ClipNotFound`]；
    /// - 片段是音频片段 → [`ModelError::ClipContentKindMismatch`]；
    /// - 音符身份已存在 → [`ModelError::DuplicateEntityId`]；
    /// - 音符本身非法 → 冒泡音符校验错误。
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
    ///
    /// # Errors
    ///
    /// - 片段不存在 → [`ModelError::ClipNotFound`]；
    /// - 片段不是 MIDI 片段 → [`ModelError::ClipContentKindMismatch`]；
    /// - 音符不存在 → [`ModelError::NoteNotFound`]。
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
    ///
    /// # Errors
    ///
    /// 片段或音符不存在时返回对应错误。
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
    ///
    /// # Errors
    ///
    /// 片段或音符不存在时返回对应错误。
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
