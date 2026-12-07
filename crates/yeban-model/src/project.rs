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
            return Err(ModelError::NonFiniteValue {
                field: "device.param.value",
                value: f64::from(self.value),
            });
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
            return Err(ModelError::NonFiniteValue {
                field: "macro.mapping.depth",
                value: f64::from(self.depth),
            });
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
            return Err(ModelError::NonFiniteValue {
                field: "automation.point.value",
                value: f64::from(self.value),
            });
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
            return Err(ModelError::NonFiniteValue {
                field: "automation.lane.domain.min",
                value: f64::from(first),
            });
        }
        if !second.is_finite() {
            return Err(ModelError::NonFiniteValue {
                field: "automation.lane.domain.max",
                value: f64::from(second),
            });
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
                return Err(ModelError::EntityKeyMismatch {
                    key: *point_id,
                    embedded: point.id,
                });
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
            return Err(ModelError::NonFiniteValue {
                field: "clip.audio.stretch_ratio",
                value: f64::from(self.stretch_ratio),
            });
        }
        if !(crate::music::AUDIO_CLIP_STRETCH_MIN..=crate::music::AUDIO_CLIP_STRETCH_MAX)
            .contains(&self.stretch_ratio)
        {
            return Err(ModelError::AudioClipStretchOutOfRange {
                value: self.stretch_ratio,
            });
        }
        if !self.pitch_shift_cents.is_finite() {
            return Err(ModelError::NonFiniteValue {
                field: "clip.audio.pitch_shift_cents",
                value: f64::from(self.pitch_shift_cents),
            });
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
                        return Err(ModelError::EntityKeyMismatch {
                            key: *key,
                            embedded: note.id,
                        });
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
                    return Err(ModelError::NonFiniteValue {
                        field: "clip.audio.gain_db",
                        value: f64::from(*gain_db),
                    });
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
            let Some(entry) = clip_pool.get(clip_id) else {
                return Err(ModelError::ClipNotFound { id: *clip_id });
            };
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
        let Some(group) = self.take_groups.get(&placement.id) else {
            return vec![TakeSegment {
                clip_id: placement.clip_id,
                start_tick: start,
                end_tick: end,
            }];
        };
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
        let Some(first) = chain.keys.first() else {
            return Err(ModelError::LaneChainKeysEmpty {
                name: chain.name.clone(),
            });
        };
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
                return Err(ModelError::NonFiniteValue {
                    field: "track.lane_chains.pan",
                    value: f64::from(pan),
                });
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
                return Err(ModelError::NonFiniteValue {
                    field: "track.lane_chains.gain_db",
                    value: f64::from(gain_db),
                });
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
            return Err(ModelError::NonFiniteValue {
                field: "track.volume_db",
                value: f64::from(self.volume_db),
            });
        }
        if !self.pan.is_finite() {
            return Err(ModelError::NonFiniteValue {
                field: "track.pan",
                value: f64::from(self.pan),
            });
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
                return Err(ModelError::NonFiniteValue {
                    field: "track.tune_offset_cents",
                    value: cents,
                });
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
                return Err(ModelError::EntityKeyMismatch {
                    key: *placement_id,
                    embedded: placement.id,
                });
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
                return Err(ModelError::NonFiniteValue {
                    field: "scene.tempo",
                    value: tempo,
                });
            }
            if !(MIN_BPM..=MAX_BPM).contains(&tempo) {
                return Err(ModelError::BpmOutOfRange { value: tempo });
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
            return Err(ModelError::NonFiniteValue {
                field: "routing.edge.gain_db",
                value: f64::from(gain_db),
            });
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
                return Err(ModelError::DuplicateEntityId { id: *node });
            }
        }
        for (key, edge) in &self.edges {
            if *key != edge.id {
                return Err(ModelError::EntityKeyMismatch {
                    key: *key,
                    embedded: edge.id,
                });
            }
            for endpoint in [edge.source_node, edge.destination_node] {
                if !seen.contains(&endpoint) {
                    return Err(ModelError::RoutingNodeNotFound { id: endpoint });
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
                        let Some(&cycle_start) = positions.get(&next) else {
                            continue;
                        };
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
    /// 上述两条之一成立时返回对应错误。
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
            return Err(ModelError::NonFiniteValue {
                field: "bpm",
                value: self.bpm,
            });
        }
        if !(MIN_BPM..=MAX_BPM).contains(&self.bpm) {
            return Err(ModelError::BpmOutOfRange { value: self.bpm });
        }
        for (tick, bpm) in &self.tempo_map {
            if *tick == 0 {
                return Err(ModelError::TempoMapZeroTick { tick: 0 });
            }
            if !bpm.is_finite() {
                return Err(ModelError::NonFiniteValue {
                    field: "tempo_map.bpm",
                    value: *bpm,
                });
            }
            if !(MIN_BPM..=MAX_BPM).contains(bpm) {
                return Err(ModelError::BpmOutOfRange { value: *bpm });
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
                return Err(ModelError::TrackNotFound {
                    id: self.master_bus_track_id,
                });
            }
        } else {
            let master =
                self.tracks
                    .get(&self.master_bus_track_id)
                    .ok_or(ModelError::TrackNotFound {
                        id: self.master_bus_track_id,
                    })?;
            if master.kind != TrackKind::Master {
                return Err(ModelError::MasterBusKindMismatch {
                    id: self.master_bus_track_id,
                });
            }
        }

        for (key, track) in &self.tracks {
            if *key != track.id {
                return Err(ModelError::EntityKeyMismatch {
                    key: *key,
                    embedded: track.id,
                });
            }
            track.validate()?;
            if let Some(folder_id) = track.folder_id
                && !self.tracks.contains_key(&folder_id)
            {
                return Err(ModelError::TrackNotFound { id: folder_id });
            }
            for placement in track.clips.values() {
                if !self.clip_pool.contains_key(&placement.clip_id) {
                    return Err(ModelError::ClipNotFound {
                        id: placement.clip_id,
                    });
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
                    return Err(ModelError::EntityKeyMismatch {
                        key: *placement_id,
                        embedded: group.id,
                    });
                }
                match owners.get(placement_id).copied().unwrap_or(0) {
                    0 => {
                        return Err(ModelError::TakeGroupOrphan {
                            placement: *placement_id,
                        });
                    }
                    1 => {}
                    _ => return Err(ModelError::DuplicateEntityId { id: *placement_id }),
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
                let Some(active_clip) = group.active_clip() else {
                    return Err(ModelError::TakeGroupEmpty {
                        placement: *placement_id,
                    });
                };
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
                    return Err(ModelError::DuplicateEntityId { id: *id });
                }
                if !self.tracks.contains_key(id) {
                    return Err(ModelError::TrackNotFound { id: *id });
                }
            }
        }

        for (key, entry) in &self.clip_pool {
            if *key != entry.id {
                return Err(ModelError::EntityKeyMismatch {
                    key: *key,
                    embedded: entry.id,
                });
            }
            entry.content.validate()?;
        }

        for (key, section) in &self.sections {
            if *key != section.id {
                return Err(ModelError::EntityKeyMismatch {
                    key: *key,
                    embedded: section.id,
                });
            }
            section.validate()?;
        }

        for (key, scene) in &self.scenes {
            if *key != scene.id {
                return Err(ModelError::EntityKeyMismatch {
                    key: *key,
                    embedded: scene.id,
                });
            }
            scene.validate()?;
            // Session 插槽的跨引用：`track` 必须存在，`placement` 必须**住在**
            // 这条轨上，且它指向的片段池条目存在。三件事任一不成立都响亮拒收：
            // 一个指向别人轨的摆放会让"格子里是哪条片段"在 UI 与播放器之间
            // 变成两套答案；一个悬空摆放会让格子永远点不出声音。
            for (track_id, placement_id) in &scene.slots {
                let Some(track) = self.tracks.get(track_id) else {
                    return Err(ModelError::TrackNotFound { id: *track_id });
                };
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
                    return Err(ModelError::ClipPlacementNotFound { id: *placement_id });
                };
                if !self.clip_pool.contains_key(&placement.clip_id) {
                    return Err(ModelError::ClipNotFound {
                        id: placement.clip_id,
                    });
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
                return Err(ModelError::RoutingNodeNotFound { id: *node });
            }
        } else if !self.routing_graph.nodes.contains(&self.master_bus_track_id) {
            return Err(ModelError::RoutingNodeNotFound {
                id: self.master_bus_track_id,
            });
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
            return Err(ModelError::DuplicateEntityId { id: track.id });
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
            return Err(ModelError::TrackNotFound { id: *id });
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
        self.tracks
            .get(id)
            .ok_or(ModelError::TrackNotFound { id: *id })
    }

    /// 可变访问音轨。
    ///
    /// # Errors
    ///
    /// 音轨不存在 → [`ModelError::TrackNotFound`]。
    pub fn track_mut(&mut self, id: &EntityId) -> Result<&mut TrackV3, ModelError> {
        self.tracks
            .get_mut(id)
            .ok_or(ModelError::TrackNotFound { id: *id })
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
            return Err(ModelError::DuplicateEntityId { id: entry.id });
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
            .ok_or(ModelError::ClipNotFound { id: *id })?;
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
            .ok_or(ModelError::ClipNotFound { id: *id })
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
            .ok_or(ModelError::ClipContentKindMismatch { id: *clip_id })?;
        if notes.contains_key(&note.id) {
            return Err(ModelError::DuplicateEntityId { id: note.id });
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
            .ok_or(ModelError::ClipContentKindMismatch { id: *clip_id })?;
        notes
            .remove(note_id)
            .ok_or(ModelError::NoteNotFound { id: *note_id })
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
            .ok_or(ModelError::ClipContentKindMismatch { id: *clip_id })?;
        notes
            .get_mut(note_id)
            .ok_or(ModelError::NoteNotFound { id: *note_id })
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
            .ok_or(ModelError::ClipNotFound { id: *clip_id })?;
        let notes = entry
            .content
            .notes()
            .ok_or(ModelError::ClipContentKindMismatch { id: *clip_id })?;
        notes
            .get(note_id)
            .ok_or(ModelError::NoteNotFound { id: *note_id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // 样本夹具的唯一事实源在 `crate::samples`（同一个 `filled_project` 也被
    // `examples/export_schema_samples.rs` 使用，避免"测试一套、导出另一套"）。
    use crate::samples::{filled_project, fixture_id, master_track, midi_clip, midi_track};

    #[test]
    fn project_license_and_attribution_are_optional_and_old_documents_stay_byte_identical() {
        // 新样本必须带工程级许可与统一署名。
        for sample in [
            crate::samples::default_project(),
            crate::samples::filled_project(),
            crate::samples::demo_project(),
        ] {
            assert_eq!(sample.license.as_deref(), Some("GPL-3.0-only"));
            assert_eq!(
                sample.attribution.as_deref(),
                Some("Yeban project contributors")
            );
        }

        // 旧工程（无两个顶层键）必须按 None 载入，且重新序列化时**不写出**这两个键。
        let mut legacy = crate::samples::filled_project();
        legacy.license = None;
        legacy.attribution = None;
        let legacy_text = serde_json::to_string(&legacy).expect("旧工程文本");
        let parsed: YebanProjectV1 = serde_json::from_str(&legacy_text).expect("旧工程必须能载入");
        assert_eq!(parsed.license, None);
        assert_eq!(parsed.attribution, None);
        assert_eq!(
            serde_json::to_string(&parsed).expect("重新序列化"),
            legacy_text,
            "旧工程缺省两个字段时，序列化必须逐字节不变"
        );
    }

    #[test]
    fn asset_metadata_media_length_is_optional_and_backward_compatible() {
        let legacy = serde_json::json!({
            "hash": "00".repeat(32),
            "original_path": "samples/old.wav",
            "byte_len": 48_044_u64,
            "media_kind": "Audio",
            "license": "CC0-1.0"
        });
        let parsed: AssetMetadata =
            serde_json::from_value(legacy.clone()).expect("旧工程必须能载入");
        assert_eq!(parsed.frames, None);
        assert_eq!(parsed.sample_rate, None);
        let written = serde_json::to_value(&parsed).expect("序列化");
        assert!(
            written.get("frames").is_none() && written.get("sample_rate").is_none(),
            "None 不得落盘（旧工程逐字节不变）: {written}"
        );

        let mut measured = parsed;
        measured.frames = Some(96_000);
        measured.sample_rate = Some(48_000);
        let value = serde_json::to_value(&measured).expect("序列化");
        let back: AssetMetadata = serde_json::from_value(value).expect("回读");
        assert_eq!(back.frames, Some(96_000));
        assert_eq!(back.sample_rate, Some(48_000));
    }
    #[test]
    fn transport_punch_ticks_are_optional_on_disk() {
        let old = serde_json::json!({
            "metronome_enabled": false,
            "count_in_bars": 0,
            "launch_quantization": "Bar",
        });
        let mut decoded: TransportConfig = serde_json::from_value(old.clone()).expect("old config");
        assert_eq!(
            (decoded.punch_in_tick, decoded.punch_out_tick),
            (None, None)
        );
        assert_eq!(serde_json::to_value(decoded).expect("serialize"), old);
        decoded.punch_in_tick = Some(960);
        decoded.punch_out_tick = Some(1920);
        let encoded = serde_json::to_value(decoded).expect("serialize punch");
        assert_eq!(encoded["punch_in_tick"], 960);
        assert_eq!(encoded["punch_out_tick"], 1920);
        assert_eq!(
            serde_json::from_value::<TransportConfig>(encoded).expect("round trip"),
            decoded
        );
    }

    #[test]
    fn metronome_volume_defaults_on_old_load_and_persists_only_when_non_default() {
        // 旧工程没有 metronome_volume ⇒ 读满音量，且重新序列化不写出该键。
        let old = serde_json::json!({
            "metronome_enabled": false,
            "count_in_bars": 0,
            "launch_quantization": "Bar",
        });
        let decoded: TransportConfig =
            serde_json::from_value(old.clone()).expect("旧工程必须能载入");
        assert_eq!(decoded.metronome_volume, METRONOME_VOLUME_DEFAULT);
        assert_eq!(serde_json::to_value(decoded).expect("serialize"), old);

        // 非默认档必须落盘并原样读回（0 是合法的静音档，不能被当成缺省吞掉）。
        let mut quiet = decoded;
        quiet.metronome_volume = 0;
        let encoded = serde_json::to_value(quiet).expect("serialize quiet");
        assert_eq!(encoded["metronome_volume"], 0);
        let back: TransportConfig = serde_json::from_value(encoded).expect("round trip");
        assert_eq!(back.metronome_volume, 0);

        // 上限常量与缺省一致（100%），避免滑出 0..=100 口径。
        assert_eq!(METRONOME_VOLUME_DEFAULT, METRONOME_VOLUME_MAX);
    }

    #[test]
    fn transport_config_default_uses_documented_metronome_volume() {
        // T-FIX-2005583：`Default` 必须取文档缺省 100。derive 的 `u8` 缺省 0
        // 会让 Logic 导入（`import_logic.rs` 经 `TransportConfig::default()`）
        // 与 `default_project()` 的工程节拍器默认静音。
        let config = TransportConfig::default();
        assert_eq!(config.metronome_volume, METRONOME_VOLUME_DEFAULT);
        assert!(!config.metronome_enabled);
        assert_eq!(config.count_in_bars, 0);
        assert_eq!(config.launch_quantization, LaunchQuantization::Bar);
        assert_eq!(config.punch_in_tick, None);
        assert_eq!(config.punch_out_tick, None);

        // 缺省 100 属 `skip_serializing_if` 口径 ⇒ 默认工程不写出该键。
        let project = crate::samples::default_project();
        let value = serde_json::to_value(project).expect("默认工程必须可序列化");
        assert!(
            value["transport"].get("metronome_volume").is_none(),
            "默认音量即文档缺省 ⇒ 不落盘：{}",
            value["transport"]
        );
    }

    #[test]
    fn source_start_samples_is_absent_when_none_and_defaults_on_old_load() {
        let placement = ClipPlacement::default();
        let value = serde_json::to_value(placement).expect("摆放必须可序列化");
        assert!(
            value.get("source_start_samples").is_none(),
            "None 是旧工程/未裁剪的一等状态 ⇒ 不落盘，旧工程字节不变：{value}"
        );
        let old: ClipPlacement = serde_json::from_value(value.clone()).expect("缺字段必须可读");
        assert_eq!(old.source_start_samples, None);

        let mut with_source = value;
        with_source["source_start_samples"] = serde_json::json!(12_345_u64);
        let decoded: ClipPlacement =
            serde_json::from_value(with_source).expect("显式素材内起点必须可读");
        assert_eq!(decoded.source_start_samples, Some(12_345));
        assert_eq!(decoded.validate(), Ok(()));
    }

    #[test]
    fn schema_version_is_one_per_adr_0001_d3() {
        assert_eq!(SCHEMA_VERSION, 1);
        assert_eq!(YebanProjectV1::default().schema_version, 1);
    }

    #[test]
    fn default_project_is_valid_and_readable() {
        let project = YebanProjectV1::default();
        assert_eq!(project.check_readable(), Ok(()));
        assert_eq!(project.validate(), Ok(()));
    }

    #[test]
    fn version_gate_rejects_too_new_schema() {
        let project = YebanProjectV1 {
            schema_version: SCHEMA_VERSION + 1,
            ..YebanProjectV1::default()
        };
        assert_eq!(
            project.check_readable(),
            Err(ModelError::SchemaVersionTooNew {
                found: SCHEMA_VERSION + 1,
                supported: READER_SCHEMA_VERSION,
            })
        );
    }

    #[test]
    fn version_gate_rejects_reader_that_is_too_old() {
        let project = YebanProjectV1 {
            min_reader_version: READER_SCHEMA_VERSION + 1,
            ..YebanProjectV1::default()
        };
        assert_eq!(
            project.check_readable(),
            Err(ModelError::ReaderTooOld {
                required: READER_SCHEMA_VERSION + 1,
                actual: READER_SCHEMA_VERSION,
            })
        );
    }

    #[test]
    fn bpm_out_of_range_is_rejected() {
        for bad in [19.9_f64, 999.5, 0.0, -120.0, f64::NAN, f64::INFINITY] {
            let project = YebanProjectV1 {
                bpm: bad,
                ..YebanProjectV1::default()
            };
            assert!(
                project.validate().is_err(),
                "bpm {bad} 必须被拒绝, 实际 {:?}",
                project.validate()
            );
        }
        for good in [MIN_BPM, 120.0, MAX_BPM] {
            let project = YebanProjectV1 {
                bpm: good,
                ..YebanProjectV1::default()
            };
            assert_eq!(project.validate(), Ok(()), "bpm {good} 必须被接受");
        }
    }

    #[test]
    fn time_signature_constraints_are_enforced() {
        let bad_numerator = YebanProjectV1 {
            time_signature: TimeSignature {
                numerator: 0,
                denominator: 4,
            },
            ..YebanProjectV1::default()
        };
        assert_eq!(
            bad_numerator.validate(),
            Err(ModelError::TimeSignatureNumeratorOutOfRange { value: 0 })
        );

        let bad_numerator_high = YebanProjectV1 {
            time_signature: TimeSignature {
                numerator: 33,
                denominator: 4,
            },
            ..YebanProjectV1::default()
        };
        assert_eq!(
            bad_numerator_high.validate(),
            Err(ModelError::TimeSignatureNumeratorOutOfRange { value: 33 })
        );

        let bad_denominator = YebanProjectV1 {
            time_signature: TimeSignature {
                numerator: 7,
                denominator: 7,
            },
            ..YebanProjectV1::default()
        };
        assert_eq!(
            bad_denominator.validate(),
            Err(ModelError::TimeSignatureDenominatorUnsupported { value: 7 })
        );

        for denominator in [1_u8, 2, 4, 8, 16, 32] {
            let ok = TimeSignature {
                numerator: 6,
                denominator,
            };
            assert_eq!(ok.validate(), Ok(()), "分母 {denominator} 应合法");
        }
    }

    #[test]
    fn tempo_map_constraints_are_enforced() {
        let mut project = YebanProjectV1::default();
        project.tempo_map.insert(0, 140.0);
        assert_eq!(
            project.validate(),
            Err(ModelError::TempoMapZeroTick { tick: 0 })
        );

        let mut project = YebanProjectV1::default();
        project.tempo_map.insert(960, 19.9);
        assert_eq!(
            project.validate(),
            Err(ModelError::BpmOutOfRange { value: 19.9 })
        );

        let mut project = YebanProjectV1::default();
        project.tempo_map.insert(960, f64::NAN);
        assert!(matches!(
            project.validate(),
            Err(ModelError::NonFiniteValue {
                field: "tempo_map.bpm",
                ..
            })
        ));

        let mut project = YebanProjectV1::default();
        project.tempo_map.insert(960, 140.0);
        project.tempo_map.insert(1920, 160.0);
        assert_eq!(project.validate(), Ok(()));
    }

    #[test]
    fn time_signature_map_constraints_are_enforced() {
        let mut project = YebanProjectV1::default();
        project.time_signature_map.insert(
            0,
            TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );
        assert_eq!(
            project.validate(),
            Err(ModelError::TempoMapZeroTick { tick: 0 })
        );

        let mut project = YebanProjectV1::default();
        project.time_signature_map.insert(
            960,
            TimeSignature {
                numerator: 0,
                denominator: 4,
            },
        );
        assert_eq!(
            project.validate(),
            Err(ModelError::TimeSignatureNumeratorOutOfRange { value: 0 })
        );

        let mut project = YebanProjectV1::default();
        project.time_signature_map.insert(
            960,
            TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );
        project.time_signature_map.insert(
            1920,
            TimeSignature {
                numerator: 6,
                denominator: 8,
            },
        );
        assert_eq!(project.validate(), Ok(()));
    }

    /// 拍号分子是**闭区间** `1..=32`：两个端点都必须放行。
    ///
    /// 实测：把 `!(1..=32).contains(&self.numerator)` 改成 `!(1..32)` 时，全仓判据
    /// 保持全绿 —— 既有判据钉住了 0 与 33 这两个**区间外**的点，却没有钉住区间内
    /// 的上端点 32。
    #[test]
    fn the_time_signature_numerator_upper_bound_is_inclusive() {
        for numerator in [1_u8, 32] {
            assert_eq!(
                TimeSignature {
                    numerator,
                    denominator: 4,
                }
                .validate(),
                Ok(()),
                "分子 {numerator} 是闭区间的端点, 必须合法"
            );
        }
    }

    #[test]
    fn key_signature_validation_accepts_valid_range_and_rejects_out_of_range() {
        for sharps_flats in -7..=7 {
            for is_minor in [false, true] {
                let ks = KeySignature {
                    sharps_flats,
                    is_minor,
                };
                assert_eq!(
                    ks.validate(),
                    Ok(()),
                    "调号 {sharps_flats} (小调={is_minor}) 在 -7..=7 范围内必须合法"
                );
            }
        }
        for out_of_range in [-8_i8, 8, -128, 127] {
            let ks = KeySignature {
                sharps_flats: out_of_range,
                is_minor: false,
            };
            assert_eq!(
                ks.validate(),
                Err(ModelError::KeySignatureSharpsFlatsOutOfRange {
                    value: out_of_range
                }),
                "调号 {out_of_range} 超出 -7..=7 范围必须被拒"
            );
        }

        let mut doc = YebanProjectV1::default();
        assert_eq!(doc.key_signature, None);
        assert_eq!(doc.validate(), Ok(()));

        doc.key_signature = Some(KeySignature {
            sharps_flats: 4,
            is_minor: true,
        });
        assert_eq!(doc.validate(), Ok(()));

        doc.key_signature = Some(KeySignature {
            sharps_flats: 9,
            is_minor: false,
        });
        assert_eq!(
            doc.validate(),
            Err(ModelError::KeySignatureSharpsFlatsOutOfRange { value: 9 })
        );
    }

    #[test]
    fn sample_rate_and_block_size_enums_reject_unknown_values() {
        assert_eq!(SampleRate::from_hz(48_000), Ok(SampleRate::Hz48000));
        assert_eq!(
            SampleRate::from_hz(44_101),
            Err(ModelError::SampleRateUnsupported { value: 44_101 })
        );
        assert!(SampleRate::from_hz(0).is_err());
        assert_eq!(BlockSize::from_frames(256), Ok(BlockSize::Frames256));
        assert_eq!(
            BlockSize::from_frames(200),
            Err(ModelError::BlockSizeUnsupported { value: 200 })
        );
        assert!(BlockSize::from_frames(0).is_err());
    }

    #[test]
    fn numeric_enums_serialize_as_integers() {
        let json = serde_json::to_string(&SampleRate::Hz44100).expect("serialize");
        assert_eq!(json, "44100");
        let back: SampleRate = serde_json::from_str("192000").expect("deserialize");
        assert_eq!(back, SampleRate::Hz192000);
        assert!(serde_json::from_str::<SampleRate>("12345").is_err());

        let json = serde_json::to_string(&BlockSize::Frames64).expect("serialize");
        assert_eq!(json, "64");
        assert!(serde_json::from_str::<BlockSize>("65").is_err());
    }

    #[test]
    fn string_enums_match_schema_literals() {
        assert_eq!(
            serde_json::to_string(&BitDepth::Int24).expect("serde"),
            "\"Int24\""
        );
        assert_eq!(
            serde_json::to_string(&PanLaw::ConstantPowerMinus4_5dB).expect("serde"),
            "\"ConstantPowerMinus4_5dB\""
        );
        assert_eq!(
            serde_json::to_string(&TrackKind::AuxReturn).expect("serde"),
            "\"AuxReturn\""
        );
        assert_eq!(
            serde_json::to_string(&PanLaw::ConstantPowerMinus6dB).expect("serde"),
            "\"ConstantPowerMinus6dB\""
        );
        assert_eq!(
            serde_json::to_string(&BitDepth::Float32).expect("serde"),
            "\"Float32\""
        );
    }

    #[test]
    fn top_level_has_no_redundant_sample_rate() {
        let value = serde_json::to_value(YebanProjectV1::default()).expect("to_value");
        let map = value.as_object().expect("object");
        assert!(
            !map.contains_key("sample_rate"),
            "顶层不得有冗余 sample_rate (唯一来源是 audio_config)"
        );
        assert!(
            !map.contains_key("pan_law"),
            "顶层不得有第二份 pan_law (唯一来源是 audio_config)"
        );
        assert_eq!(
            map.get("audio_config")
                .and_then(|audio| audio.get("sample_rate"))
                .and_then(serde_json::Value::as_u64),
            Some(48_000),
            "audio_config.sample_rate 必须是整数 48000"
        );
    }

    #[test]
    fn required_top_level_keys_are_all_serialized() {
        let value = serde_json::to_value(YebanProjectV1::default()).expect("to_value");
        let map = value.as_object().expect("object");
        for key in [
            "schema_version",
            "min_reader_version",
            "writer_version",
            "id",
            "title",
            "bpm",
            "time_signature",
            "audio_config",
            "tracks",
            "clip_pool",
            "routing_graph",
        ] {
            assert!(map.contains_key(key), "schema required key `{key}` 缺失");
        }
        let ulid = map
            .get("id")
            .and_then(serde_json::Value::as_str)
            .expect("id 是字符串");
        assert_eq!(ulid.len(), 26, "id 必须是 26 字符 ULID");
    }

    #[test]
    fn tracks_and_clip_pool_are_json_objects_and_edges_are_arrays() {
        let value = serde_json::to_value(YebanProjectV1::default()).expect("to_value");
        assert!(value["tracks"].is_object(), "tracks 必须是 JSON 对象");
        assert!(value["clip_pool"].is_object(), "clip_pool 必须是 JSON 对象");
        assert!(
            value["routing_graph"]["nodes"].is_array(),
            "routing_graph.nodes 必须是数组"
        );
        assert!(
            value["routing_graph"]["edges"].is_array(),
            "routing_graph.edges 必须是数组 (schemas/project.schema.json)"
        );
    }

    #[test]
    fn routing_edges_serialize_in_key_order_and_round_trip() {
        let node_a = fixture_id(1);
        let node_b = fixture_id(2);
        let mut edges = BTreeMap::new();
        // 逆序插入：序列化必须仍然按键升序（确定性导出）。
        for id in [fixture_id(30), fixture_id(20), fixture_id(10)] {
            edges.insert(
                id,
                RoutingEdge {
                    id,
                    source_node: node_a,
                    destination_node: node_b,
                    kind: RoutingKind::TrackToBus,
                    gain_db: Some(-3.0),
                    source_lane: None,
                    dest_lane: None,
                },
            );
        }
        let graph = RoutingGraph {
            nodes: vec![node_a, node_b],
            edges,
        };
        assert_eq!(graph.validate(), Ok(()));
        let json = serde_json::to_string(&graph).expect("serialize");
        let array_start = json.find("\"edges\":[").expect("edges 是数组");
        let expected_first = fixture_id(10).to_canonical_string();
        let expected_last = fixture_id(30).to_canonical_string();
        let first_pos = json.find(&expected_first).expect("包含最小键");
        let last_pos = json.find(&expected_last).expect("包含最大键");
        assert!(array_start < first_pos && first_pos < last_pos, "{json}");
        let back: RoutingGraph = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, graph);
    }

    #[test]
    fn routing_graph_rejects_dangling_endpoints_and_duplicate_nodes() {
        let node_a = fixture_id(1);
        let ghost = fixture_id(99);
        let edge_id = fixture_id(10);
        let graph = RoutingGraph {
            nodes: vec![node_a],
            edges: BTreeMap::from([(
                edge_id,
                RoutingEdge {
                    id: edge_id,
                    source_node: node_a,
                    destination_node: ghost,
                    kind: RoutingKind::BusToMaster,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            )]),
        };
        assert_eq!(
            graph.validate(),
            Err(ModelError::RoutingNodeNotFound { id: ghost })
        );

        let duplicated = RoutingGraph {
            nodes: vec![node_a, node_a],
            edges: BTreeMap::new(),
        };
        assert_eq!(
            duplicated.validate(),
            Err(ModelError::DuplicateEntityId { id: node_a })
        );
    }

    /// ⭐ 判据（[MODEL-AST-003] 装载强制）：JSON 里未按字典序排列的
    /// `nodes`，反序列化后必须有序；已排序的装载后逐字不变。
    ///
    /// 为什么需要：`AddRoutingNode` 的二分插入与它的逆操作都只在
    /// 列表已然有序时成立 —— 装载是唯一能对所有入口一并强制的层。
    /// 本判据直接钉住 `Deserialize` 的排序行为（容器层的留痕判据在
    /// `tests/container_roundtrip.rs`）。
    #[test]
    fn routing_graph_deserialize_sorts_nodes() {
        let (a, b, c) = (fixture_id(1), fixture_id(2), fixture_id(3));
        let unsorted = format!(r#"{{"nodes":["{c}","{a}","{b}"],"edges":[]}}"#);
        let graph: RoutingGraph = serde_json::from_str(&unsorted).expect("未排序的图必须能装载");
        assert_eq!(graph.nodes, vec![a, b, c], "装载必须把 nodes 排到字典序");
        let sorted = format!(r#"{{"nodes":["{a}","{b}","{c}"],"edges":[]}}"#);
        let graph: RoutingGraph = serde_json::from_str(&sorted).expect("已排序的图必须能装载");
        assert_eq!(graph.nodes, vec![a, b, c], "已排序的装载后逐字不变");
        // `sort_nodes` 的留痕返回值：改过序 ⇒ true，未改 ⇒ false。
        let mut graph = RoutingGraph {
            nodes: vec![c, a, b],
            edges: BTreeMap::new(),
        };
        assert!(graph.sort_nodes(), "未排序时 sort_nodes 必须报 true");
        assert_eq!(graph.nodes, vec![a, b, c]);
        assert!(!graph.sort_nodes(), "已排序时 sort_nodes 必须报 false");
    }

    /// 主总线必须出现在 `routing_graph.nodes` 里 —— 两个方向各一条。
    ///
    /// 与 `routing_graph_rejects_dangling_endpoints_and_duplicate_nodes` 的分工：
    /// 那一条问的是**单张图内部**自洽（边的两端必须在 `nodes` 里）；本判据问的是
    /// **跨集合**自洽（唯一声学出口必须够得着）。图自己的 `validate()` 结构上问不出
    /// 后者 —— 它看不到 `tracks` 与 `master_bus_track_id`。
    ///
    /// 下游证据：`crates/yeban-engine/src/graph.rs` 的 `PdcPlan::compute` 以"主总线在
    /// `nodes` 里"为前置条件，否则 `PdcError::UnknownMaster`。
    #[test]
    fn master_bus_track_must_be_reachable_in_the_routing_graph() {
        let master_id = fixture_id(3);
        let mut project = YebanProjectV1 {
            tracks: BTreeMap::from([(master_id, master_track(master_id))]),
            master_bus_track_id: master_id,
            ..YebanProjectV1::default()
        };
        // 没有 `nodes` 时引擎拒绝渲染；模型必须与它同口径。
        assert_eq!(
            project.validate(),
            Err(ModelError::RoutingNodeNotFound { id: master_id }),
            "主总线不在 routing_graph.nodes 里必须被拒绝 (下游 PdcPlan::compute 会报 UnknownMaster)"
        );

        project.routing_graph.nodes = vec![master_id];
        assert_eq!(
            project.validate(),
            Ok(()),
            "把主总线放进 nodes 之后必须合法"
        );

        // T-FIX-2005376：`remove_track` 必须原子收走节点与入/出边；留悬空身份会让
        // 导出/引擎在 `RoutingNodeNotFound` 上失败。
        let lead_id = fixture_id(4);
        project
            .insert_track(midi_track(lead_id))
            .expect("插入一条 MIDI 轨");
        project.routing_graph.nodes = vec![master_id, lead_id];
        assert_eq!(project.validate(), Ok(()));
        let removed = project.remove_track(&lead_id).expect("被插入的轨必须存在");
        assert_eq!(removed.id, lead_id);
        assert_eq!(
            project.routing_graph.nodes,
            vec![master_id],
            "RemoveTrack 必须收走被删轨的路由节点"
        );
    }

    /// 空工程一侧：任何节点身份都不可能对应存在的音轨 ⇒ 必须为空。
    #[test]
    fn an_empty_project_may_not_declare_routing_nodes() {
        let ghost = fixture_id(77);
        let mut project = YebanProjectV1::default();
        assert_eq!(project.validate(), Ok(()));
        project.routing_graph.nodes = vec![ghost];
        assert_eq!(
            project.validate(),
            Err(ModelError::RoutingNodeNotFound { id: ghost }),
            "0 轨工程声明节点身份必须被拒绝 (没有任何音轨能拥有它)"
        );
    }

    #[test]
    fn duplicate_routing_edge_in_json_is_rejected() {
        let node_a = fixture_id(1);
        let node_b = fixture_id(2);
        let edge_id = fixture_id(10);
        let edge = RoutingEdge {
            id: edge_id,
            source_node: node_a,
            destination_node: node_b,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        };
        let edge_json = serde_json::to_string(&edge).expect("serialize");
        let json = format!(
            "{{\"nodes\":[{:?},{:?}],\"edges\":[{edge_json},{edge_json}]}}",
            node_a.to_canonical_string(),
            node_b.to_canonical_string()
        );
        assert!(serde_json::from_str::<RoutingGraph>(&json).is_err());
    }

    #[test]
    fn track_pan_out_of_range_is_rejected() {
        let id = fixture_id(5);
        let track = TrackV3 {
            pan: 1.5,
            ..midi_track(id)
        };
        assert_eq!(
            track.validate(),
            Err(ModelError::PanOutOfRange { value: 1.5 })
        );
        let nan = TrackV3 {
            pan: f32::NAN,
            ..midi_track(id)
        };
        match nan.validate() {
            Err(ModelError::NonFiniteValue { field, value }) => {
                assert_eq!(field, "track.pan");
                assert!(value.is_nan(), "NaN 必须原样报出, 实际 {value}");
            }
            other => panic!("NaN 声相必须被拒绝, 实际 {other:?}"),
        }
        let edges = [-1.0_f32, -0.5, 0.0, 1.0];
        for pan in edges {
            let ok = TrackV3 {
                pan,
                ..midi_track(id)
            };
            assert_eq!(ok.validate(), Ok(()), "pan {pan} 合法");
        }
    }

    #[test]
    fn collection_key_must_match_embedded_id() {
        let key = fixture_id(1);
        let other = fixture_id(2);
        let master_id = fixture_id(3);
        let mut project = YebanProjectV1 {
            tracks: BTreeMap::from([
                (master_id, master_track(master_id)),
                (key, midi_track(other)),
            ]),
            master_bus_track_id: master_id,
            ..YebanProjectV1::default()
        };
        assert_eq!(
            project.validate(),
            Err(ModelError::EntityKeyMismatch {
                key,
                embedded: other,
            })
        );

        project.tracks = BTreeMap::from([(key, midi_track(key))]);
        project.master_bus_track_id = key;
        // 非 Master 类型不能当主总线
        assert_eq!(
            project.validate(),
            Err(ModelError::MasterBusKindMismatch { id: key })
        );
    }

    /// 类别 2/5 的系统性判据：**每一个**带内嵌身份字段的集合都必须核对"键 == 内嵌身份"。
    ///
    /// 实测：`collection_key_must_match_embedded_id` 只覆盖 `tracks` 一格；把
    /// `clip_pool` / `sections` / `scenes` / `assets` / 摆放 / 自动化点 / 路由边 的核对
    /// **逐个**关掉时，全仓判据保持全绿 —— 于是一份"键与内嵌身份不一致"的文件会被放行，
    /// 而按 BTreeMap 遍历的消费者与按内嵌 id 寻址的消费者会把它读成两件事。
    #[test]
    fn every_collection_key_must_match_its_embedded_identity() {
        let other = fixture_id(2);

        // ① `clip_pool`
        let mut project = filled_project();
        let clip = project
            .clip_pool
            .values()
            .next()
            .expect("至少一个片段")
            .clone();
        let embedded = clip.id;
        project.clip_pool.insert(other, clip);
        assert_eq!(
            project.validate(),
            Err(ModelError::EntityKeyMismatch {
                key: other,
                embedded,
            })
        );

        // ② `sections`
        let mut project = filled_project();
        let section = project
            .sections
            .values()
            .next()
            .expect("至少一个段落")
            .clone();
        let embedded = section.id;
        project.sections.insert(other, section);
        assert_eq!(
            project.validate(),
            Err(ModelError::EntityKeyMismatch {
                key: other,
                embedded,
            })
        );

        // ③ `scenes`
        let mut project = filled_project();
        let scene = project
            .scenes
            .values()
            .next()
            .expect("至少一个场景")
            .clone();
        let embedded = scene.id;
        project.scenes.insert(other, scene);
        assert_eq!(
            project.validate(),
            Err(ModelError::EntityKeyMismatch {
                key: other,
                embedded,
            })
        );

        // ④ `assets`（键是 CAS 摘要，错误变体是 `AssetKeyMismatch`）
        let mut project = filled_project();
        let metadata = project
            .assets
            .values()
            .next()
            .expect("至少一条资产")
            .clone();
        let embedded = metadata.hash.clone();
        let foreign = AssetHash::of_bytes(b"a-foreign-asset-key");
        assert_ne!(foreign, embedded, "探针键必须与内嵌摘要不同");
        project.assets.insert(foreign.clone(), metadata);
        assert_eq!(
            project.validate(),
            Err(ModelError::AssetKeyMismatch {
                key: foreign,
                embedded,
            })
        );

        // ⑤ 音轨内的**摆放**
        let mut project = filled_project();
        let track_id = project
            .tracks
            .iter()
            .find(|(_, track)| !track.clips.is_empty())
            .map(|(id, _)| *id)
            .expect("至少一条轨带摆放");
        let placement = project.tracks[&track_id]
            .clips
            .values()
            .next()
            .expect("摆放")
            .to_owned();
        let embedded = placement.id;
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨道")
            .clips
            .insert(other, placement);
        assert_eq!(
            project.validate(),
            Err(ModelError::EntityKeyMismatch {
                key: other,
                embedded,
            })
        );

        // ⑥ 音轨内的**自动化点**
        let mut project = filled_project();
        let (track_id, target) = project
            .tracks
            .iter()
            .find_map(|(track_id, track)| {
                track
                    .automation_lanes
                    .iter()
                    .find(|(_, lane)| !lane.points.is_empty())
                    .map(|(target, _)| (*track_id, *target))
            })
            .expect("至少一条泳道带采样点");
        let point = project.tracks[&track_id]
            .automation_lanes
            .get(&target)
            .expect("泳道")
            .points
            .values()
            .next()
            .expect("采样点")
            .to_owned();
        let embedded = point.id;
        project
            .tracks
            .get_mut(&track_id)
            .expect("轨道")
            .automation_lanes
            .get_mut(&target)
            .expect("泳道")
            .points
            .insert(other, point);
        assert_eq!(
            project.validate(),
            Err(ModelError::EntityKeyMismatch {
                key: other,
                embedded,
            })
        );

        // ⑦ 路由图的**边**
        let mut project = filled_project();
        let edge = project
            .routing_graph
            .edges
            .values()
            .next()
            .expect("至少一条边")
            .to_owned();
        let embedded = edge.id;
        project.routing_graph.edges.insert(other, edge);
        assert_eq!(
            project.validate(),
            Err(ModelError::EntityKeyMismatch {
                key: other,
                embedded,
            })
        );
    }

    #[test]
    fn dangling_folder_and_clip_references_are_rejected() {
        let track_id = fixture_id(1);
        let master_id = fixture_id(2);
        let ghost = fixture_id(77);
        let mut project = YebanProjectV1 {
            tracks: BTreeMap::from([
                (master_id, master_track(master_id)),
                (
                    track_id,
                    TrackV3 {
                        folder_id: Some(ghost),
                        ..midi_track(track_id)
                    },
                ),
            ]),
            master_bus_track_id: master_id,
            ..YebanProjectV1::default()
        };
        assert_eq!(
            project.validate(),
            Err(ModelError::TrackNotFound { id: ghost })
        );

        project.tracks.get_mut(&track_id).expect("track").folder_id = None;
        let placement_id = fixture_id(50);
        project
            .tracks
            .get_mut(&track_id)
            .expect("track")
            .clips
            .insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id: ghost,
                    ..ClipPlacement::default()
                },
            );
        assert_eq!(
            project.validate(),
            Err(ModelError::ClipNotFound { id: ghost })
        );
    }

    #[test]
    fn note_insertion_and_removal_are_checked() {
        let track_id = fixture_id(1);
        let master_id = fixture_id(2);
        let clip_id = fixture_id(3);
        let note_id = fixture_id(4);
        let mut project = YebanProjectV1 {
            tracks: BTreeMap::from([
                (master_id, master_track(master_id)),
                (track_id, midi_track(track_id)),
            ]),
            master_bus_track_id: master_id,
            // 主总线必须在 `nodes` 里，否则 `validate()` 会按"够不着唯一声学出口"拒绝
            // （本条判据末尾就断言了 `validate() == Ok`）。
            routing_graph: RoutingGraph {
                nodes: vec![master_id],
                edges: BTreeMap::new(),
            },
            ..YebanProjectV1::default()
        };
        project
            .insert_clip(midi_clip(clip_id))
            .expect("insert clip");

        let note = MidiNote::new(note_id, 0, 60, 240);
        project.insert_note(&clip_id, note.clone()).expect("insert");
        assert_eq!(project.note(&clip_id, &note_id).expect("get"), &note);
        assert_eq!(
            project.insert_note(&clip_id, note.clone()),
            Err(ModelError::DuplicateEntityId { id: note_id })
        );

        let illegal = MidiNote {
            velocity: 200,
            ..MidiNote::new(fixture_id(9), 0, 60, 240)
        };
        assert_eq!(
            project.insert_note(&clip_id, illegal),
            Err(ModelError::VelocityOutOfRange { value: 200 })
        );

        let removed = project.remove_note(&clip_id, &note_id).expect("remove");
        assert_eq!(removed, note);
        assert_eq!(
            project.remove_note(&clip_id, &note_id),
            Err(ModelError::NoteNotFound { id: note_id })
        );
        assert_eq!(project.validate(), Ok(()));
    }

    /// 类别⑤（幂等性）：[`YebanProjectV1`] 的六个**增删入口**重复调用第二遍必须被拒绝，
    /// 且文档**逐字节不动**。
    ///
    /// 为什么需要这条：既有判据 `note_insertion_and_removal_are_checked` 只覆盖
    /// `insert_note` / `remove_note` 的错误码，**没有**断言"被拒之后文档没变"，
    /// 而 `insert_track` / `insert_clip` / `remove_track` / `remove_clip` 四条
    /// **连错误码都没有判据**。"先改一半再发现身份重复"正是这类入口最容易犯的错。
    /// 读数（改动前，在 `src/project.rs` 的测试区内取行号）：`TrackNotFound` 只有 1 处命中，
    /// 落在 `validate()` 判据 `dangling_folder_and_clip_references_are_rejected` 里；
    /// `ClipNotFound` 同理 1 处；`DuplicateEntityId` 2 处，分别在路由节点与音符上 ——
    /// 四条增删入口一个都没有。
    ///
    /// 单位：六个入口各一对调用，比较的是 `serde_json::to_vec` 的字节数组。
    #[test]
    fn repeated_insert_and_remove_are_rejected_without_touching_the_document() {
        /// 先记下"第一遍之前"的字节，再断言"第一遍真的改了"，
        /// 最后断言第二遍返回**指定错误码**且字节回到第一遍之后的那一串。
        fn assert_repeat_rejected(
            label: &str,
            mut project: YebanProjectV1,
            expected: ModelError,
            apply: impl Fn(&mut YebanProjectV1) -> Result<(), ModelError>,
        ) {
            let before = serde_json::to_vec(&project).expect("序列化");
            apply(&mut project).unwrap_or_else(|error| panic!("{label} 第一遍必须成功: {error}"));
            let after_first = serde_json::to_vec(&project).expect("序列化");
            assert_ne!(before, after_first, "{label} 第一遍必须真的改变文档");
            assert_eq!(
                apply(&mut project),
                Err(expected),
                "{label} 第二遍必须被拒绝"
            );
            assert_eq!(
                serde_json::to_vec(&project).expect("序列化"),
                after_first,
                "{label} 第二遍被拒之后文档必须逐字节不动"
            );
            project
                .validate()
                .unwrap_or_else(|error| panic!("{label} 两次调用之后文档必须仍合法: {error}"));
        }

        let track_id = fixture_id(1);
        let master_id = fixture_id(2);
        let clip_id = fixture_id(3);
        let note_id = fixture_id(4);

        // 夹具：一条主总线 + 一个 MIDI 片段（主总线必须在 `nodes` 里，否则 `validate()` 拒绝）。
        let fixture = || {
            let mut project = YebanProjectV1 {
                tracks: BTreeMap::from([(master_id, master_track(master_id))]),
                master_bus_track_id: master_id,
                routing_graph: RoutingGraph {
                    nodes: vec![master_id],
                    edges: BTreeMap::new(),
                },
                ..YebanProjectV1::default()
            };
            project
                .insert_clip(midi_clip(clip_id))
                .expect("夹具片段必须能插入");
            project
        };

        // ① 同一音轨插入两次。
        let track = midi_track(track_id);
        assert_repeat_rejected(
            "insert_track",
            fixture(),
            ModelError::DuplicateEntityId { id: track_id },
            |project| project.insert_track(track.clone()),
        );

        // ② 同一片段插入两次。
        let extra_clip = midi_clip(fixture_id(5));
        assert_repeat_rejected(
            "insert_clip",
            fixture(),
            ModelError::DuplicateEntityId { id: fixture_id(5) },
            |project| project.insert_clip(extra_clip.clone()),
        );

        // ③ 同一音轨移除两次（先建一条待移除的音轨）。
        let mut with_track = fixture();
        with_track
            .insert_track(midi_track(track_id))
            .expect("建待移除音轨");
        assert_repeat_rejected(
            "remove_track",
            with_track,
            ModelError::TrackNotFound { id: track_id },
            |project| project.remove_track(&track_id).map(|_removed| ()),
        );

        // ④ 同一片段移除两次。
        assert_repeat_rejected(
            "remove_clip",
            fixture(),
            ModelError::ClipNotFound { id: clip_id },
            |project| project.remove_clip(&clip_id).map(|_removed| ()),
        );

        // ⑤ 同一音符插入两次。
        let note = MidiNote::new(note_id, 0, 60, 240);
        assert_repeat_rejected(
            "insert_note",
            fixture(),
            ModelError::DuplicateEntityId { id: note_id },
            |project| project.insert_note(&clip_id, note.clone()),
        );

        // ⑥ 同一音符移除两次。
        let mut with_note = fixture();
        with_note
            .insert_note(&clip_id, MidiNote::new(note_id, 0, 60, 240))
            .expect("建待移除音符");
        assert_repeat_rejected(
            "remove_note",
            with_note,
            ModelError::NoteNotFound { id: note_id },
            |project| project.remove_note(&clip_id, &note_id).map(|_removed| ()),
        );
    }

    #[test]
    fn audio_clip_rejects_note_operations() {
        let clip_id = fixture_id(3);
        let mut project = YebanProjectV1::default();
        project
            .insert_clip(ClipPoolEntry {
                id: clip_id,
                name: "Kick".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::of_bytes(b"kick"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            })
            .expect("insert");
        assert_eq!(
            project.insert_note(&clip_id, MidiNote::default()),
            Err(ModelError::ClipContentKindMismatch { id: clip_id })
        );
    }

    #[test]
    fn btreemap_iteration_and_serialization_are_order_independent() {
        let master_id = fixture_id(2);
        let ascending = [fixture_id(10), fixture_id(20), fixture_id(30)];
        let mut forward = YebanProjectV1 {
            tracks: BTreeMap::from([(master_id, master_track(master_id))]),
            master_bus_track_id: master_id,
            ..YebanProjectV1::default()
        };
        let mut backward = forward.clone();
        for id in ascending {
            forward.insert_track(midi_track(id)).expect("insert");
        }
        for id in ascending.into_iter().rev() {
            backward.insert_track(midi_track(id)).expect("insert");
        }
        assert_eq!(
            serde_json::to_string(&forward).expect("serde"),
            serde_json::to_string(&backward).expect("serde"),
            "插入顺序不得影响序列化字节 (BTreeMap 确定性)"
        );
    }

    #[test]
    fn project_serde_round_trip_preserves_everything() {
        let project = filled_project();
        assert_eq!(project.validate(), Ok(()), "{:?}", project.validate());
        let json = serde_json::to_string_pretty(&project).expect("serialize");
        let back: YebanProjectV1 = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, project);
    }

    /// [ARCH-PDC-001, ADR-0001 D43] `bypassed` / `params` / `latency_samples` 现在**必需**。
    ///
    /// 本判据是旧判据（"缺 `latency_samples` 读成 0"）的**反向**：D43 之后
    /// 缺失必须响亮失败，而**显式** `0` 仍然是合法的"零延迟设备"上报值，必须能往返。
    #[test]
    fn device_latency_bypass_and_params_are_required_and_round_trip() {
        let full = r#"{
            "id": "00000000000000000000000000",
            "name": "Device",
            "kind": "InternalInstrument",
            "bypassed": false,
            "params": [],
            "latency_samples": 1024
        }"#;
        let device: DeviceDefinition = serde_json::from_str(full).expect("完整设备必须可读");
        assert_eq!(device.latency_samples, 1024);
        assert_eq!(device.validate(), Ok(()));

        // 三个字段各自缺失都必须被单独拒绝（不是"读成 0 / 空集"）。
        for (missing, partial) in [
            (
                "latency_samples",
                r#"{"id":"00000000000000000000000000","name":"D","kind":"InternalInstrument","bypassed":false,"params":[]}"#,
            ),
            (
                "bypassed",
                r#"{"id":"00000000000000000000000000","name":"D","kind":"InternalInstrument","params":[],"latency_samples":0}"#,
            ),
            (
                "params",
                r#"{"id":"00000000000000000000000000","name":"D","kind":"InternalInstrument","bypassed":false,"latency_samples":0}"#,
            ),
        ] {
            let error =
                serde_json::from_str::<DeviceDefinition>(partial).expect_err("缺必需字段必须失败");
            let expected = format!("missing field `{missing}`");
            assert!(
                error.to_string().contains(&expected),
                "错误必须点名 {expected}, 实测: {error}"
            );
        }

        // **显式** 0 是合法上报值（零延迟设备），必需性不等于"必须非零"。
        let mut zero = device.clone();
        zero.latency_samples = 0;
        let json = serde_json::to_string(&zero).expect("serialize");
        assert!(
            json.contains("\"latency_samples\":0"),
            "显式 0 必须真的被序列化出来: {json}"
        );
        let back: DeviceDefinition = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, zero);

        // 填充样本必须覆盖非零情形, 否则"字段可用"这件事没有样本证据
        let filled = crate::samples::filled_project();
        let any_nonzero = filled
            .tracks
            .values()
            .flat_map(|track| track.devices.iter())
            .any(|d| d.latency_samples > 0);
        assert!(any_nonzero, "填充样本里至少要有一个非零延迟设备");
    }

    #[test]
    fn device_param_and_macro_ranges_are_checked() {
        let device = DeviceDefinition {
            params: vec![ParameterValue {
                name: "cutoff".to_owned(),
                value: f32::INFINITY,
                unit: Some("Hz".to_owned()),
            }],
            ..DeviceDefinition::default()
        };
        assert!(matches!(
            device.validate(),
            Err(ModelError::NonFiniteValue { .. })
        ));

        let macro_parameter = MacroParameter {
            value: 1.5,
            ..MacroParameter::default()
        };
        assert_eq!(
            macro_parameter.validate(),
            Err(ModelError::MacroValueOutOfRange { value: 1.5 })
        );

        let mapping = MacroMapping {
            target: AutomationTarget::TrackVolume {
                track_id: fixture_id(1),
            },
            depth: f32::NAN,
        };
        assert!(matches!(
            mapping.validate(),
            Err(ModelError::NonFiniteValue { .. })
        ));
    }

    #[test]
    fn section_scene_and_loop_ranges_are_checked() {
        let section = SectionV3 {
            id: fixture_id(1),
            name: "Intro".to_owned(),
            start_tick: 960,
            end_tick: 960,
            color: None,
        };
        assert_eq!(section.validate(), Err(ModelError::ZeroDuration));

        let scene = SceneV3 {
            id: fixture_id(2),
            name: "Verse".to_owned(),
            tempo: Some(1000.0),
            color: None,
            slots: Default::default(),
        };
        assert_eq!(
            scene.validate(),
            Err(ModelError::BpmOutOfRange { value: 1000.0 })
        );

        let loop_config = LoopConfig {
            enabled: true,
            start_tick: 480,
            end_tick: 480,
        };
        assert_eq!(loop_config.validate(), Err(ModelError::ZeroDuration));
        let disabled = LoopConfig {
            enabled: false,
            start_tick: 480,
            end_tick: 0,
        };
        assert_eq!(disabled.validate(), Ok(()));
    }

    /// 读取 `schemas/project.schema.json` 里每个顶层键声明的 JSON 类型。
    ///
    /// 这里**故意不手抄**契约：手抄出来的第二份事实源会在契约改动后变成谎言
    /// （第一版就是手抄表 + 断言"分歧恰好是 writer_version 一项"，而契约修好之后
    /// 那张表仍在宣称契约写的是 `integer`）。现在这份测试直接读真实契约文件，
    /// 于是"实现与契约的类型分歧"这件事只有一个事实源。
    fn schema_top_level_types() -> std::collections::BTreeMap<String, String> {
        let path = schema_path("project.schema.json");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("读取 {} 失败: {err}", path.display()));
        let schema: serde_json::Value =
            serde_json::from_str(&text).expect("schema 必须是合法 JSON");
        let mut out = std::collections::BTreeMap::new();
        let properties = schema
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .expect("schema 必须有 properties 对象");
        for (key, spec) in properties {
            // 只比较**直接声明 type** 的键；用 oneOf/anyOf 表达的键交给真正的
            // jsonschema 对账 (scripts/gates/validate_schemas.py) 去管。
            if let Some(type_name) = spec.get("type").and_then(serde_json::Value::as_str) {
                out.insert(key.clone(), type_name.to_owned());
            }
        }
        out
    }

    /// `schemas/` 目录：`<repo>/schemas/<name>`。
    fn schema_path(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("schemas")
            .join(name)
    }

    /// `serde_json::Value` 的 JSON Schema 类型名。
    fn json_type(value: &serde_json::Value) -> &'static str {
        match value {
            serde_json::Value::Null => "null",
            serde_json::Value::Bool(_) => "boolean",
            serde_json::Value::Number(number) => {
                if number.is_i64() || number.is_u64() {
                    "integer"
                } else {
                    "number"
                }
            }
            serde_json::Value::String(_) => "string",
            serde_json::Value::Array(_) => "array",
            serde_json::Value::Object(_) => "object",
        }
    }

    /// 实现的序列化结果与 `schemas/project.schema.json` 的顶层类型**必须完全一致**。
    ///
    /// 历史：这条判据最初手抄了一张契约类型表，并断言"分歧恰好只有 `writer_version` 一项"
    /// （当时契约写 `integer`，而 ADR-0001 D3 裁定它是语义版本字符串）。
    /// 契约已按 D11 收紧为 `string`，于是那项"已留痕的分歧"**不再存在**，
    /// 本判据随之改为直接读契约文件并断言**零分歧** —— 契约再漂移就立刻变红。
    #[test]
    fn implementation_matches_the_schema_type_table_exactly() {
        let mut project = YebanProjectV1 {
            license: Some("GPL-3.0-only".to_owned()),
            attribution: Some("Yeban project contributors".to_owned()),
            embedded_samples: std::collections::BTreeMap::from([(
                "assets/samples/kit/001.sfz".to_owned(),
                "0".repeat(64),
            )]),
            track_order: vec![fixture_id(2)],
            lyrics: vec![crate::lyrics::LyricLine {
                start_tick: 0,
                text: "x".to_owned(),
            }],
            ..YebanProjectV1::default()
        };
        // `embedded_samples`、`track_order`、`lyrics`、`license`、`attribution` 是顶层
        // 仅有的五个 `skip_serializing_if` 字段（空表/None 不写出 —— 与 `sampler: None`
        // 同一条 discipline，旧工程逐字节不动）⇒ 默认工程的序列化里没有它们；类型对账
        // 须用一份带条目的工程，否则本判据会把"有意省略"误报成"契约要求但实现未序列化"。
        // `embedded_samples` 的值是 64 位小写十六进制（与契约的 pattern 同一条），键是
        // 渲染根相对路径（与保存侧的落点同一条）；`track_order` 的值是一条 ULID（与契约
        // 的 pattern 同一条）。本判据只量 JSON 类型，⛔ 不量文档合法性（默认工程本就没有轨道）。
        project.take_groups.insert(
            fixture_id(50),
            TakeGroup {
                id: fixture_id(50),
                takes: vec![fixture_id(10)],
                active_take: 0,
                comp_regions: vec![CompRegion {
                    start_tick: 0,
                    end_tick: 480,
                    take: 0,
                }],
            },
        );
        let value = serde_json::to_value(project).expect("to_value");
        let mut divergences: Vec<String> = Vec::new();
        let table = schema_top_level_types();
        assert!(
            table.contains_key("writer_version"),
            "契约必须声明 writer_version 的类型"
        );
        for (key, expected) in &table {
            let Some(actual_value) = value.get(key) else {
                divergences.push(format!("{key}: 契约要求但实现未序列化"));
                continue;
            };
            let actual = json_type(actual_value);
            if actual != expected {
                divergences.push(format!("{key}: schema={expected}, actual={actual}"));
            }
        }
        assert_eq!(
            divergences,
            Vec::<String>::new(),
            "实现与 schemas/project.schema.json 的顶层类型出现分歧；\
             要么改实现，要么改契约并在 docs/adr/ADR-0001 留痕（不许两边各说各话）"
        );
    }

    /// 样本导出：走 `crate::samples::export_all`（与
    /// `examples/export_schema_samples.rs` **同一个**入口），命名遵循
    /// `scripts/gates/validate_schemas.py` 的 `project.<name>.json` / `ops.<name>.json` 前缀约定。
    #[test]
    fn export_schema_samples_to_target() {
        let dir = crate::samples::default_out_dir();
        let written = crate::samples::export_all(&dir).expect("导出规范样本");
        assert_eq!(written.len(), 5, "必须导出 5 份样本: {written:?}");
        for path in &written {
            assert!(path.is_file(), "{} 必须存在", path.display());
        }

        // 两次导出必须逐字节相同（样本是跨语言对账口径，不能漂移）。
        let before = read_all(&written);
        let again = crate::samples::export_all(&dir).expect("再次导出规范样本");
        assert_eq!(before, read_all(&again), "样本导出必须逐字节稳定");
    }

    /// 读出一批样本文件的内容（顺序与传入一致）。
    fn read_all(paths: &[std::path::PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|path| std::fs::read_to_string(path).expect("read sample"))
            .collect()
    }

    // -----------------------------------------------------------------------
    // 类别 1（非有限输入）与类别 4（参数极值）：机械枚举 + 逐项判定
    //
    // 手册口径：「先用 grep 机械列出同类全部候选，再汇成一张表逐项判定」。
    // Rust 没有反射，因此清单直接从源码文本推出来（`struct`／`enum` 体，
    // 枚举载荷字段、`Option<f32>`、`Vec<f32>` 这类容器类型与数值类型别名都看得见），
    // 再与冻结表**双向**比较。
    // -----------------------------------------------------------------------

    use crate::ops::Op;

    /// 三个非有限 `f32`：逐项判定必须对它们**逐一**成立。
    const NON_FINITE_F32: [f32; 3] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];

    /// 三个非有限 `f64`。
    const NON_FINITE_F64: [f64; 3] = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];

    /// 机械清单（本 crate 全部数值字段声明的唯一事实源）。
    ///
    /// 键的形态 `<crate 相对路径>::<拥有者>::<成员>`；枚举载荷字段写作
    /// `<变体>.<字段>`（一个枚举里可以有两个同名字段，例如 `Op::SetParam.old_val`
    /// 与 `Op::SetMacro.old_val`）。
    ///
    /// 量什么：`crates/yeban-model/src/**/*.rs` 里**承载数值**的字段声明条数 ——
    /// 类型原文里出现 `f32`／`f64` 标识符（含 `Option<f32>`／`Vec<f32>`／`[f64; 4]`），
    /// 或类型是数值类型别名（`type X = f32;`）。单位：条（实测 40）。
    const NUMERIC_FIELD_INVENTORY: &[&str] = &[
        // `ModelError` 的 `value` 是**输出载体**（错误里携带的被拒值），不是入口：
        // 它不进文档、不需要判据，故在 `NUMERIC_FIELD_POLICY` 里显式豁免。
        "src/error.rs::ModelError::ProbabilityOutOfRange.value",
        "src/error.rs::ModelError::BpmOutOfRange.value",
        "src/error.rs::ModelError::NonFiniteValue.value",
        "src/error.rs::ModelError::PanOutOfRange.value",
        "src/error.rs::ModelError::GainOutOfRange.value",
        "src/error.rs::ModelError::LaneChainPanOutOfRange.value",
        "src/error.rs::ModelError::LaneChainGainOutOfRange.value",
        "src/error.rs::ModelError::MacroValueOutOfRange.value",
        "src/error.rs::ModelError::MacroDepthOutOfRange.value",
        "src/error.rs::ModelError::TrackTuneOutOfRange.value",
        "src/error.rs::ModelError::AudioClipStretchOutOfRange.value",
        "src/error.rs::ModelError::AudioClipPitchOutOfRange.value",
        // T-FIX-2002199：`clip_fade` 的内部归一化多项式系数。它们不持久化、
        // 不进入工程文档，只由规划器从有限帧/非零淡化长度派生；登记是让
        // “源码里的 f32/f64 字段必须被看见”这条机械判据继续覆盖内部类型。
        "src/clip_fade.rs::GainSquaredPoly::c0",
        "src/clip_fade.rs::GainSquaredPoly::c1",
        "src/clip_fade.rs::GainSquaredPoly::c2",
        // beat 导入（P0）：错误载体与提案的单一速度值，判定见 NUMERIC_FIELD_POLICY。
        "src/beat_import.rs::BeatImportError::BpmOutOfRange.bpm",
        "src/beat_import.rs::BeatImportError::InvalidTimestamp.value",
        "src/beat_import.rs::BeatImportError::NonMonotonic.current",
        "src/beat_import.rs::BeatImportError::NonMonotonic.previous",
        "src/beat_import.rs::BeatImportProposal::uniform_bpm",
        // 持久化实体与 Op 载荷
        "src/music.rs::MidiNote::probability",
        "src/ops.rs::Op::SetRoutingGain.old_gain_db",
        "src/ops.rs::Op::SetRoutingGain.new_gain_db",
        "src/ops.rs::Op::SetClipGain.old_gain_db",
        "src/ops.rs::Op::SetClipGain.new_gain_db",
        "src/ops.rs::Op::SetClipAudioTransform.old_stretch_ratio",
        "src/ops.rs::Op::SetClipAudioTransform.old_pitch_shift_cents",
        "src/ops.rs::Op::SetClipAudioTransform.new_stretch_ratio",
        "src/ops.rs::Op::SetClipAudioTransform.new_pitch_shift_cents",
        "src/ops.rs::Op::SetNoteExpression.old_probability",
        "src/ops.rs::Op::SetNoteExpression.new_probability",
        "src/ops.rs::Op::SetParam.old_val",
        "src/ops.rs::Op::SetParam.new_val",
        "src/ops.rs::Op::SetMacro.old_val",
        "src/ops.rs::Op::SetMacro.new_val",
        "src/ops.rs::Op::SetTempo.old_bpm",
        "src/ops.rs::Op::SetTempo.new_bpm",
        "src/ops.rs::Op::SetTempoPoint.new_bpm",
        "src/ops.rs::Op::SetTempoPoint.old_bpm",
        "src/ops.rs::Op::SetTrackTune.old_tune_cents",
        "src/ops.rs::Op::SetTrackTune.new_tune_cents",
        "src/preset.rs::PresetSend::gain_db",
        "src/preset.rs::PresetReverb::reverb_size",
        "src/preset.rs::PresetReverb::reverb_damp",
        "src/preset.rs::PresetReverb::reverb_wet",
        "src/preset.rs::PresetReverb::reverb_predelay_s",
        "src/preset.rs::PresetConvolution::conv_predelay_s",
        "src/preset.rs::PresetConvolution::conv_dry",
        "src/preset.rs::PresetConvolution::conv_wet",
        "src/preset.rs::PresetConvolution::conv_ir_gain_db",
        "src/preset.rs::PresetConvolution::conv_ir_decay_s",
        "src/project.rs::ParameterValue::value",
        "src/project.rs::MacroMapping::depth",
        "src/project.rs::MacroParameter::value",
        "src/project.rs::AutomationPoint::value",
        "src/project.rs::AutomationValueDomain::min",
        "src/project.rs::AutomationValueDomain::max",
        // `Repr` 是 `AutomationValueDomain::deserialize` 的私有中间体，两端点
        // 只能经 `AutomationValueDomain::new` 进入（同一个有限性判据）。
        "src/project.rs::Repr::min",
        "src/project.rs::Repr::max",
        "src/project.rs::ClipContent::Audio.gain_db",
        "src/project.rs::ClipContent::Audio.stretch_ratio",
        "src/project.rs::ClipContent::Audio.pitch_shift_cents",
        "src/project.rs::AudioClipTransform::stretch_ratio",
        "src/project.rs::AudioClipTransform::pitch_shift_cents",
        "src/project.rs::LaneChainDef::pan",
        "src/project.rs::LaneChainDef::gain_db",
        "src/project.rs::TrackV3::volume_db",
        "src/project.rs::TrackV3::pan",
        "src/project.rs::TrackV3::tune_offset_cents",
        "src/project.rs::SceneV3::tempo",
        "src/project.rs::RoutingEdge::gain_db",
        "src/project.rs::YebanProjectV1::bpm",
        // `#339`：`TempoMap` 是 `bpm` ＋ `tempo_map` 的播放投影（tick 0 的基准速度）。
        "src/time_math.rs::TempoMap::base_bpm",
        // T-FIX-2012541（OPT-07）：`SegmentPrefix` 是 `TempoMap` 的派生缓存——
        // 每段速度与累积量只由 `base_bpm`＋`points` 派生，不持久化、不参与相等性；
        // 前缀和按原分段顺序累加，查询答案与线性实现逐位相同。
        "src/time_math.rs::SegmentPrefix::bpms",
        "src/time_math.rs::SegmentPrefix::cum",
        "src/automation.rs::CompiledAutomationLane::first_value",
    ];

    /// 一个数值字段的判定探针：`Err(理由)` 表示判定不成立。
    type NumericProbe = fn() -> Result<(), String>;

    /// **逐项判定表**：清单里除 `ModelError` 输出载体之外的每一个数值字段一行。
    ///
    /// 行 = `(清单键, 判定结论, 探针)`。键集合必须**恰好**等于
    /// `NUMERIC_FIELD_INVENTORY` 减去那 10 个输出载体（多一行、少一行都红；
    /// 第 8 个是逐件处理线期 2 的 `LaneChainPanOutOfRange.value`，第 9 个是
    /// P4 的 `LaneChainGainOutOfRange.value`，与 `PanOutOfRange.value`
    /// 同为错误输出载体）。
    const NUMERIC_FIELD_POLICY: &[(&str, &str, NumericProbe)] = &[
        (
            "src/beat_import.rs::BeatImportError::BpmOutOfRange.bpm",
            "推导速度落在 MIN_BPM..=MAX_BPM 之外即拒绝并携带该值",
            probe_beat_import_bpm_out_of_range,
        ),
        (
            "src/beat_import.rs::BeatImportError::InvalidTimestamp.value",
            "时间戳非有限或为负即拒绝并携带该值",
            probe_beat_import_invalid_timestamp,
        ),
        (
            "src/beat_import.rs::BeatImportError::NonMonotonic.current",
            "时间戳非严格递增即拒绝并携带当前值",
            probe_beat_import_non_monotonic,
        ),
        (
            "src/beat_import.rs::BeatImportError::NonMonotonic.previous",
            "时间戳非严格递增即拒绝并携带前一个值",
            probe_beat_import_non_monotonic,
        ),
        (
            "src/beat_import.rs::BeatImportProposal::uniform_bpm",
            "等间隔时间戳的单一速度落在 MIN_BPM..=MAX_BPM 内才产出提案",
            probe_beat_import_uniform_bpm,
        ),
        (
            "src/music.rs::MidiNote::probability",
            "非有限拒绝（ProbabilityOutOfRange）；0.0..=1.0 外拒绝；None=必然触发",
            probe_midi_note_probability,
        ),
        (
            "src/ops.rs::Op::SetRoutingGain.old_gain_db",
            "旧值只做逐位比较：NaN 不可能与文档里的有限值逐位相等 ⇒ OpStateMismatch",
            probe_set_routing_gain_old,
        ),
        (
            "src/ops.rs::Op::SetRoutingGain.new_gain_db",
            "非有限拒绝（routing.edge.gain_db）；有限极值接受（dB 无模型级范围）",
            probe_set_routing_gain_new,
        ),
        (
            "src/ops.rs::Op::SetClipGain.old_gain_db",
            "旧值只做逐位比较：NaN 与 -0.0 都不可能等于文档里的 +0.0 ⇒ OpStateMismatch",
            probe_set_clip_gain_old,
        ),
        (
            "src/ops.rs::Op::SetClipGain.new_gain_db",
            "非有限拒绝（clip.audio.gain_db）；有限极值接受（dB 无模型级范围）",
            probe_set_clip_gain_new,
        ),
        (
            "src/ops.rs::Op::SetClipAudioTransform.old_stretch_ratio",
            "旧值只做逐位比较：NaN 不可能与文档里的有限值逐位相等 ⇒ OpStateMismatch",
            probe_set_clip_audio_transform_old,
        ),
        (
            "src/ops.rs::Op::SetClipAudioTransform.old_pitch_shift_cents",
            "旧值只做逐位比较 ⇒ OpStateMismatch",
            probe_set_clip_audio_transform_old,
        ),
        (
            "src/ops.rs::Op::SetClipAudioTransform.new_stretch_ratio",
            "非有限 / 0.25..=4.0 之外拒绝；两端接受",
            probe_set_clip_audio_transform_new,
        ),
        (
            "src/ops.rs::Op::SetClipAudioTransform.new_pitch_shift_cents",
            "非有限 / ±1200 音分之外拒绝；两端接受",
            probe_set_clip_audio_transform_new,
        ),
        (
            "src/ops.rs::Op::SetNoteExpression.old_probability",
            "旧值只做逐位比较：NaN 与 -0.0 都不可能等于文档里的 +0.0 ⇒ OpStateMismatch",
            probe_set_note_expression_old,
        ),
        (
            "src/ops.rs::Op::SetNoteExpression.new_probability",
            "非有限与 0.0..=1.0 外都报 ProbabilityOutOfRange；区间端点接受",
            probe_set_note_expression_new,
        ),
        (
            "src/ops.rs::Op::SetParam.old_val",
            "旧值只做逐位比较：NaN ⇒ OpStateMismatch",
            probe_set_param_old,
        ),
        (
            "src/ops.rs::Op::SetParam.new_val",
            "非有限拒绝（param.value）；声相 -1..=1、音量/发送 -60..=12、宏 0..=1 外拒绝；设备参数无范围",
            probe_set_param_new,
        ),
        (
            "src/ops.rs::Op::SetMacro.old_val",
            "旧值只做逐位比较：NaN ⇒ OpStateMismatch",
            probe_set_macro_old,
        ),
        (
            "src/ops.rs::Op::SetMacro.new_val",
            "非有限与越界都报 MacroValueOutOfRange；0.0/1.0 接受",
            probe_set_macro_new,
        ),
        (
            "src/ops.rs::Op::SetTempo.old_bpm",
            "旧值只做逐位比较：NaN ⇒ OpStateMismatch（bpm 无 NaN 的合法状态）",
            probe_set_tempo_old,
        ),
        (
            "src/ops.rs::Op::SetTempo.new_bpm",
            "非有限与 20.0..=999.0 外都报 BpmOutOfRange；区间端点接受",
            probe_set_tempo_new,
        ),
        (
            "src/ops.rs::Op::SetTempoPoint.new_bpm",
            "非有限报 NonFiniteValue；20.0..=999.0 外报 BpmOutOfRange",
            probe_set_tempo_point_new,
        ),
        (
            "src/ops.rs::Op::SetTempoPoint.old_bpm",
            "旧值只做逐位比较：NaN ⇒ OpStateMismatch",
            probe_set_tempo_point_old,
        ),
        (
            "src/ops.rs::Op::SetTrackTune.old_tune_cents",
            "旧值只做逐位比较：NaN ⇒ OpStateMismatch（None 视作 0.0 的解出值）",
            probe_set_track_tune_old,
        ),
        (
            "src/ops.rs::Op::SetTrackTune.new_tune_cents",
            "非有限与 ±100 外都报 TrackTuneOutOfRange；区间端点接受",
            probe_set_track_tune_new,
        ),
        (
            "src/preset.rs::PresetSend::gain_db",
            "非有限拒绝（Preset::validate 的 sends 校验）；有限极值接受（dB 无模型级范围）；None=单位增益",
            probe_preset_send_gain,
        ),
        (
            "src/preset.rs::PresetReverb::reverb_size",
            "非有限拒绝（Preset::validate 的 reverb 参数校验）；有限值接受（模型级无范围）",
            probe_preset_reverb_fields,
        ),
        (
            "src/preset.rs::PresetReverb::reverb_damp",
            "非有限拒绝（Preset::validate 的 reverb 参数校验）；有限值接受（模型级无范围）",
            probe_preset_reverb_fields,
        ),
        (
            "src/preset.rs::PresetReverb::reverb_wet",
            "非有限拒绝（Preset::validate 的 reverb 参数校验）；有限值接受（模型级无范围）",
            probe_preset_reverb_fields,
        ),
        (
            "src/preset.rs::PresetReverb::reverb_predelay_s",
            "非有限拒绝（Preset::validate 的 reverb 参数校验）；有限值接受（模型级无范围）",
            probe_preset_reverb_fields,
        ),
        (
            "src/preset.rs::PresetConvolution::conv_predelay_s",
            "非有限拒绝（Preset::validate 的 convolution 参数校验）；有限值接受（模型级无范围）",
            probe_preset_convolution_fields,
        ),
        (
            "src/preset.rs::PresetConvolution::conv_dry",
            "非有限拒绝（Preset::validate 的 convolution 参数校验）；有限值接受（模型级无范围）",
            probe_preset_convolution_fields,
        ),
        (
            "src/preset.rs::PresetConvolution::conv_wet",
            "非有限拒绝（Preset::validate 的 convolution 参数校验）；有限值接受（模型级无范围）",
            probe_preset_convolution_fields,
        ),
        (
            "src/preset.rs::PresetConvolution::conv_ir_gain_db",
            "非有限拒绝（Preset::validate 的 convolution 参数校验）；有限值接受（模型级无范围）",
            probe_preset_convolution_fields,
        ),
        (
            "src/preset.rs::PresetConvolution::conv_ir_decay_s",
            "非有限拒绝（Preset::validate 的 convolution 参数校验）；有限值与 None（引擎缺省）接受",
            probe_preset_convolution_fields,
        ),
        (
            "src/project.rs::ParameterValue::value",
            "非有限拒绝（device.param.value）；有限极值接受（取值域模型不可知）",
            probe_parameter_value,
        ),
        (
            "src/project.rs::MacroMapping::depth",
            "非有限拒绝（macro.mapping.depth）；有限值一律接受（深度是目标单位，模型不可知）",
            probe_macro_mapping_depth,
        ),
        (
            "src/project.rs::MacroParameter::value",
            "非有限与越界都报 MacroValueOutOfRange；0.0/1.0 接受",
            probe_macro_parameter_value,
        ),
        (
            "src/project.rs::AutomationPoint::value",
            "非有限拒绝（automation.point.value）；有限极值接受（求值端保证有限输出）",
            probe_automation_point_value,
        ),
        (
            "src/project.rs::AutomationValueDomain::min",
            "非有限拒绝（automation.lane.domain.min）；端点按定义排序",
            probe_domain_min,
        ),
        (
            "src/project.rs::AutomationValueDomain::max",
            "非有限拒绝（automation.lane.domain.max）",
            probe_domain_max,
        ),
        (
            "src/project.rs::Repr::min",
            "私有反序列化中间体：只能经 new() 进入 ⇒ 与 AutomationValueDomain::min 同一判据",
            probe_domain_min,
        ),
        (
            "src/project.rs::Repr::max",
            "私有反序列化中间体：只能经 new() 进入 ⇒ 与 AutomationValueDomain::max 同一判据",
            probe_domain_max,
        ),
        (
            "src/project.rs::ClipContent::Audio.gain_db",
            "非有限拒绝（clip.audio.gain_db）；有限极值接受；入口（AddClip/insert_clip）已校验",
            probe_clip_audio_gain,
        ),
        (
            "src/project.rs::ClipContent::Audio.stretch_ratio",
            "非有限 / 0.25..=4.0 之外拒绝（AudioClipStretchOutOfRange）",
            probe_audio_clip_transform_stretch,
        ),
        (
            "src/project.rs::ClipContent::Audio.pitch_shift_cents",
            "非有限 / ±1200 音分之外拒绝（AudioClipPitchOutOfRange）",
            probe_audio_clip_transform_pitch,
        ),
        (
            "src/project.rs::AudioClipTransform::stretch_ratio",
            "非有限 / 0.25..=4.0 之外拒绝",
            probe_audio_clip_transform_stretch,
        ),
        (
            "src/project.rs::AudioClipTransform::pitch_shift_cents",
            "非有限 / ±1200 音分之外拒绝",
            probe_audio_clip_transform_pitch,
        ),
        (
            "src/project.rs::LaneChainDef::pan",
            "非有限拒绝（track.lane_chains.pan）；-1.0..=1.0 外报 LaneChainPanOutOfRange；None=居中",
            probe_lane_chain_pan,
        ),
        (
            "src/project.rs::LaneChainDef::gain_db",
            "非有限拒绝（track.lane_chains.gain_db）；-60.0..=24.0 外报 LaneChainGainOutOfRange；None=不覆盖",
            probe_lane_chain_gain_db,
        ),
        (
            "src/project.rs::TrackV3::volume_db",
            "非有限拒绝（track.volume_db）；dB 无模型级范围 ⇒ 有限极值接受",
            probe_track_volume_db,
        ),
        (
            "src/project.rs::TrackV3::pan",
            "非有限拒绝（track.pan）；-1.0..=1.0 外报 PanOutOfRange",
            probe_track_pan,
        ),
        (
            "src/project.rs::TrackV3::tune_offset_cents",
            "非有限报 NonFiniteValue；±100 外报 TrackTuneOutOfRange；None=无偏移",
            probe_track_tune_offset_cents,
        ),
        (
            "src/project.rs::SceneV3::tempo",
            "非有限拒绝（scene.tempo）；20.0..=999.0 外报 BpmOutOfRange；None=跟随工程",
            probe_scene_tempo,
        ),
        (
            "src/project.rs::RoutingEdge::gain_db",
            "非有限拒绝（routing.edge.gain_db）；None=单位增益；有限极值接受",
            probe_routing_edge_gain,
        ),
        (
            "src/project.rs::YebanProjectV1::bpm",
            "非有限拒绝（bpm）；20.0..=999.0 外报 BpmOutOfRange",
            probe_project_bpm,
        ),
        (
            "src/time_math.rs::SegmentPrefix::bpms",
            "派生缓存（非持久化）：每段速度与映射点一一对应；克隆后答案不变",
            probe_tempo_map_segment_prefix,
        ),
        (
            "src/time_math.rs::SegmentPrefix::cum",
            "派生缓存（非持久化）：按原分段顺序累加的未取整量；查询答案与线性实现逐位相同",
            probe_tempo_map_segment_prefix,
        ),
        (
            "src/automation.rs::CompiledAutomationLane::first_value",
            "派生缓存（非持久化）：由首个胜出顶点派生，求值与 AutomationLane::value_at 逐位一致",
            probe_compiled_automation_lane,
        ),
        (
            "src/time_math.rs::TempoMap::base_bpm",
            "投影自 `YebanProjectV1::bpm`；非有限或 <= 0 时正反向换算都返回 None",
            probe_tempo_map_base_bpm,
        ),
        (
            "src/clip_fade.rs::GainSquaredPoly::c0",
            "内部派生系数（非持久化）：由有限 u64 帧/非零淡化长度构造；`scale_at` 对非有限/非正和兜底为 1.0",
            probe_clip_fade_coefficients,
        ),
        (
            "src/clip_fade.rs::GainSquaredPoly::c1",
            "内部派生系数（非持久化）：由有限 u64 帧/非零淡化长度构造；`scale_at` 对非有限/非正和兜底为 1.0",
            probe_clip_fade_coefficients,
        ),
        (
            "src/clip_fade.rs::GainSquaredPoly::c2",
            "内部派生系数（非持久化）：由有限 u64 帧/非零淡化长度构造；`scale_at` 对非有限/非正和兜底为 1.0",
            probe_clip_fade_coefficients,
        ),
    ];

    /// `crates/yeban-model/src/**` 下（递归、按路径排序）的全部 `*.rs` 文件。
    fn source_files() -> Vec<std::path::PathBuf> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
                .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", dir.display()))
                .map(|entry| entry.expect("目录项").path())
                .collect();
            entries.sort();
            for path in entries {
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut out,
        );
        out
    }

    /// 剥掉字段声明前的可见性前缀（`pub` / `pub(crate)` / `pub(super)` / `pub(in …)`）。
    ///
    /// 字段的**数值性**与它的可见性无关，因此扫描器不得因为可见性写法不同而漏掉字段
    /// （实测：`pub(super) gain_db: f32` 对改动前的清单判据完全不可见）。
    fn strip_visibility(fragment: &str) -> &str {
        let Some(rest) = fragment.strip_prefix("pub") else {
            return fragment;
        };
        if let Some(rest) = rest.strip_prefix('(') {
            return rest
                .find(')')
                .map_or(fragment, |close| rest[close + 1..].trim_start());
        }
        if rest.starts_with(char::is_whitespace) {
            return rest.trim_start();
        }
        // 例如字段名 `public`：`pub` 只是它的前缀，不是可见性关键字。
        fragment
    }

    /// 从一个 `name: type` 片段解析出 `(字段名, 类型原文)`。
    fn field_name_and_type(fragment: &str) -> Option<(String, String)> {
        let fragment = fragment.trim().trim_end_matches(',').trim();
        // 属性与可见性都只是前缀：`#[serde(default)] pub(super) x: f32` 也是数值字段。
        let fragment = fragment
            .strip_prefix("#[")
            .and_then(|rest| rest.find(']').map(|close| &rest[close + 1..]))
            .map_or(fragment, str::trim_start);
        let fragment = strip_visibility(fragment);
        let (name, ty) = fragment.split_once(':')?;
        let name = name.trim();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return None;
        }
        Some((name.to_owned(), ty.trim().to_owned()))
    }

    /// 类型原文里是否出现 `f32`／`f64` 这两个**独立的标识符**。
    ///
    /// 按 token 而不是逐字比较：`Vec<f32>`、`[f64; 4]`、`Option<Vec<f32>>` 都是
    /// 承载数值的字段声明。实测（收紧前）：把 `probe_curve: Vec<f32>` 加进 `src/**` 时
    /// `every_numeric_field_in_the_model_is_inventoried` 保持全绿 —— 数值字段可以藏进容器类型。
    fn is_numeric_type(ty: &str) -> bool {
        ty.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|token| token == "f32" || token == "f64")
    }

    /// `Some(字段声明前缀)`：该行是一个**未完成**的字段声明 —— 类型写在下一行。
    ///
    /// 返回值保留可见性（`pub gain_db:`），因为它要与下一行拼接后交给同一个识别器。
    /// 实测：`pub gain_db:`（换行）`f32,` 这种写法对逐行识别器完全不可见，
    /// 于是一个数值字段可以用"类型换行"绕过"新数值字段必被登记"这条常驻判据。
    fn incomplete_field_prefix(line: &str) -> Option<String> {
        let line = line.split("//").next().unwrap_or(line).trim();
        let code = line
            .strip_prefix("#[")
            .and_then(|rest| rest.find(']').map(|close| &rest[close + 1..]))
            .map_or(line, str::trim_start);
        let name = strip_visibility(code).trim().strip_suffix(':')?.trim();
        (!name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
        .then(|| code.trim().to_owned())
    }

    /// 数值字段名；`aliases` 里的类型别名也算数值（`type X = f32;` 之后的 `X`）。
    ///
    /// 实测（收紧前）：`type ProbeAlias = f32;` 加 `pub gain: ProbeAlias` 对清单判据
    /// 完全不可见 —— 别名是绕过"新数值字段必被登记"的第二条常见路径。
    fn numeric_field_with(
        fragment: &str,
        aliases: &std::collections::BTreeSet<String>,
    ) -> Option<String> {
        let (name, ty) = field_name_and_type(fragment)?;
        type_is_numeric(&ty, aliases).then_some(name)
    }

    /// 类型原文是否承载数值（`f32`／`f64` 记号，或数值别名）。
    fn type_is_numeric(ty: &str, aliases: &std::collections::BTreeSet<String>) -> bool {
        is_numeric_type(ty)
            || ty
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(|token| aliases.contains(token))
    }

    /// 圆括号里**没有名字**的数值载荷（元组结构体字段、元组变体字段）。
    ///
    /// 为什么需要：`field_name_and_type` 只认 `name: type`，而
    /// `pub struct ProbeTupleNumeric(f32, f64);` 与枚举变体 `Scalar(f32)` 的载荷
    /// **没有名字**（`pub f32` 这种带可见性的写法也被 `is_numeric_type` 按记号看到）。
    /// 实测（本次注入）：两种写法各藏一个数值字段时
    /// `every_numeric_field_in_the_model_is_inventoried` 保持全绿。
    /// 命名口径：按载荷在圆括号里的位置编号（`#0`、`#1`），与 `name: type` 字段不会碰撞。
    fn numeric_unnamed_payloads(
        group: &str,
        aliases: &std::collections::BTreeSet<String>,
    ) -> Vec<String> {
        let mut found = Vec::new();
        let mut rest = group;
        while let Some(open) = rest.find('(') {
            let Some(close) = rest[open + 1..].find(')') else {
                break;
            };
            let inner = &rest[open + 1..open + 1 + close];
            for (position, part) in inner.split(',').enumerate() {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let ty = part.split_once(':').map_or(part, |(_, ty)| ty.trim());
                if type_is_numeric(ty, aliases) {
                    found.push(format!("#{position}"));
                }
            }
            rest = &rest[open + 1 + close + 1..];
        }
        found
    }

    /// 类型原文里是否还有**未闭合**的 `<`（用于把折行的字段声明攒成一行）。
    ///
    /// 实测（本次注入）：`pub probe_wrapped: Option<` 换行再写 `f32,` 时，逐行扫描器
    /// 只看第一行（`Option<` 不含完整类型）⇒ 该数值字段对清单判据不可见。
    fn has_unclosed_brackets(ty: &str) -> bool {
        let mut depth: i32 = 0;
        for ch in ty.chars() {
            match ch {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth -= 1,
                _ => {}
            }
        }
        depth > 0
    }

    /// 识别 `type NAME = <类型>;` 声明，返回 `(别名, 别名是否数值)`。
    fn type_alias(line: &str) -> Option<(String, bool)> {
        let rest = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        let rest = rest.strip_prefix("type ")?;
        let (name, rhs) = rest.split_once('=')?;
        let name = name.trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        Some((name.to_owned(), is_numeric_type(rhs)))
    }

    /// 识别 `use …::f32 as NAME;` 形态的数值别名。
    ///
    /// 实测（本次注入）：`use core::primitive::f32 as ProbeF32;` 之后的
    /// `pub probe_alias: ProbeF32` 对清单判据不可见 —— `type_alias` 只认 `type` 声明。
    fn use_alias(line: &str) -> Option<String> {
        // ⚠ **可见性前缀必须都认**（照 `extension_audit.rs` 的孤儿模块抽取器形状：
        // 前缀并列，⛔ 不另发明一套正则）。
        //
        // 实测（本次注入前的真实读数）：只认**行首** `use ` 时，一个用
        // `pub use core::primitive::f32 as MyF32;` 再导出的别名**看不见** ⇒
        // 用该别名写的数值字段**整条漏扫**：判据仍会红，但报的是"清单多了一条"
        // （方向相反 ⇒ 会把人引去删冻结清单，而正解是修这里）。
        const VISIBILITY_PREFIXES: [&str; 4] =
            ["use ", "pub use ", "pub(crate) use ", "pub(super) use "];
        let rest = VISIBILITY_PREFIXES
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix))?;
        let (path, alias) = rest.split_once(" as ")?;
        let alias = alias.trim().trim_end_matches(';').trim();
        if alias.is_empty() || !alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        is_numeric_type(path).then(|| alias.to_owned())
    }

    /// **别名表**的内存版：把一段源码文本喂进来，返回它声明的**全部数值别名**。
    ///
    /// ⚠ 为什么要它：别名表是抽取器**最容易失明**的一环（`type X = f32;` 与
    /// `use …::f32 as X;` 两种形态、后者还有四种可见性前缀）。把这一环做成
    /// **纯函数**，判据就能用**内存里的夹具文本**断言"抽取器看得见"，⛔ 而不必往
    /// `src/` 里塞一个真字段（那会污染冻结清单 `NUMERIC_FIELD_INVENTORY`）。
    fn numeric_aliases_in(text: &str) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        for line in text.lines() {
            let line = line.trim_start();
            if let Some((name, true)) = type_alias(line) {
                out.insert(name);
            }
            if let Some(name) = use_alias(line) {
                out.insert(name);
            }
        }
        out
    }

    /// 一行声明里的**全部**数值字段名。
    ///
    /// 三种形态必须都看得见（改动前它们都是盲区：把这样一个字段加进 `src/**`
    /// 不会让任何判据变红）：
    ///
    /// - 一行多个载荷字段：`One { gain_db: f32, pan: f32 },`；
    /// - 写在一行里的载荷：`enum P { One { gain_db: f32 } }`；
    /// - 写在一行里的声明：`struct S { pub gain_db: f32 }`。
    ///
    /// 做法：先剥掉行尾注释，再取出每一对花括号里的内容（嵌套时外层与内层都取出，
    /// 于是 `enum P { One { gain_db: f32 } }` 的内层能被看到），按 `,` 拆开逐段判定；
    /// 一行里一个花括号都没有时（普通的 `struct` 字段行）整行就是一段。
    fn numeric_fields_on_line(line: &str) -> Vec<String> {
        numeric_fields_on_line_with(line, &std::collections::BTreeSet::new())
    }

    /// 同上，但把数值类型别名也算作数值（`scan_numeric_fields` 用它）。
    fn numeric_fields_on_line_with(
        line: &str,
        aliases: &std::collections::BTreeSet<String>,
    ) -> Vec<String> {
        let line = line.split("//").next().unwrap_or(line);
        let mut groups: Vec<&str> = Vec::new();
        let mut starts: Vec<usize> = Vec::new();
        for (index, ch) in line.char_indices() {
            match ch {
                '{' => starts.push(index + 1),
                '}' => {
                    if let Some(start) = starts.pop() {
                        groups.push(&line[start..index]);
                    }
                }
                _ => {}
            }
        }
        if groups.is_empty() {
            groups.push(line);
        }
        let mut found = Vec::new();
        for group in groups {
            for piece in group.split(',') {
                if let Some(field) = numeric_field_with(piece, aliases) {
                    found.push(field);
                }
            }
            // 无名载荷（元组结构体 / 元组变体）没有 `name: type` 形态，按位置编号收进来。
            found.extend(numeric_unnamed_payloads(group, aliases));
        }
        found
    }

    /// 声明行上第一个载荷变体的名字（`enum P { One { … } }` ⇒ `One`）。
    fn variant_on_declaration_line(line: &str) -> String {
        let body = line.find('{').map_or("", |open| &line[open + 1..]);
        body.trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect()
    }

    /// 识别 `struct`／`enum` 声明行（必须同一行开 `{`），返回 `(是否枚举, 类型名)`。
    fn type_declaration(line: &str) -> Option<(bool, String)> {
        let rest = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        let (is_enum, rest) = if let Some(rest) = rest.strip_prefix("enum ") {
            (true, rest)
        } else {
            (false, rest.strip_prefix("struct ")?)
        };
        if !rest.contains('{') {
            return None;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        (!name.is_empty()).then_some((is_enum, name))
    }

    /// 识别**元组结构体**声明（`pub struct NAME(…);`，没有花括号）。
    ///
    /// 返回 `(类型名, 本行是否已闭合)`。实测（本次注入）：元组结构体的数值载荷
    /// （`pub struct ProbeTupleNumeric(f32, f64);`）对清单判据完全不可见 ——
    /// `type_declaration` 要求同一行开 `{`，于是整行连扫描都不会进入。
    fn tuple_struct_declaration(line: &str) -> Option<(String, bool)> {
        let rest = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        let rest = rest.strip_prefix("struct ")?;
        if !rest.contains('(') || rest.contains('{') {
            return None;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            return None;
        }
        Some((name, rest.contains(')')))
    }

    /// 扫描源码，抽出全部数值字段声明。
    ///
    /// 两遍：先收集数值类型别名（`type X = f32;` ⇒ 字段类型写 `X` 也算数值），
    /// 再抽字段。别名先于字段是因为 `src/**` 的读序与声明序无关。
    fn scan_numeric_fields() -> Vec<String> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let sources: Vec<(String, String)> = source_files()
            .into_iter()
            .map(|path| {
                let relative = path
                    .strip_prefix(root)
                    .expect("src 下的文件必在 crate 根之下")
                    .to_string_lossy()
                    .replace('\\', "/");
                (
                    relative,
                    std::fs::read_to_string(&path).expect("读取源文件"),
                )
            })
            .collect();

        // 第一遍：数值类型别名（`type X = f32;` 与 `use …::f32 as X;` 两种形态）。
        let mut aliases: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (_, text) in &sources {
            for line in text.lines() {
                if let Some((name, true)) = type_alias(line.trim_start()) {
                    aliases.insert(name);
                }
                if let Some(name) = use_alias(line.trim_start()) {
                    aliases.insert(name);
                }
            }
        }

        let mut found = Vec::new();
        for (relative, text) in &sources {
            let mut owner: Option<(bool, String, usize)> = None;
            let mut variant = String::new();
            let mut tuple_owner = false;
            let mut tuple_body = String::new();
            // "类型写在下一行"的未完成字段名前缀（见 `incomplete_field_prefix`）。
            let mut pending: Option<String> = None;
            for line in text.lines() {
                let trimmed = line.trim_start();
                let indent = line.len() - trimmed.len();
                if let Some((is_enum, name, decl_indent)) = owner.clone() {
                    // 声明体的终点：缩进不深于声明行、且以 `}`（花括号声明）或
                    // `)`（元组结构体）开头的那一行。
                    let brace_end = trimmed.starts_with('}') && indent <= decl_indent;
                    let tuple_end =
                        tuple_owner && trimmed.starts_with(')') && indent <= decl_indent;
                    if brace_end || tuple_end {
                        if tuple_owner {
                            // 元组结构体的载荷跨行时，把体拼回一个括号组再按位置收字段。
                            let wrapped = format!("({tuple_body})");
                            for field in numeric_unnamed_payloads(&wrapped, &aliases) {
                                found.push(format!("{relative}::{name}::{field}"));
                            }
                        }
                        owner = None;
                        variant.clear();
                        tuple_owner = false;
                        tuple_body.clear();
                        pending = None;
                        continue;
                    }
                    if tuple_owner {
                        tuple_body.push_str(trimmed);
                        tuple_body.push(' ');
                        continue;
                    }
                    if is_enum
                        && trimmed
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_uppercase())
                    {
                        let candidate: String = trimmed
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .collect();
                        if !candidate.is_empty() {
                            variant.clone_from(&candidate);
                        }
                    }
                    // 字段名前缀与它的类型可能分处两行 ⇒ 拼接后再抽取。
                    let joined;
                    let candidate = if let Some(prefix) = pending.take() {
                        joined = format!("{prefix} {trimmed}");
                        joined.as_str()
                    } else {
                        trimmed
                    };
                    // 折行类型：类型原文还有未闭合的 `<` 时先攒着，等括号闭合再判定
                    // （实测：`pub probe: Option<` 换行写 `f32,` 是清单判据的一条盲区）。
                    if let Some((_, ty)) = field_name_and_type(candidate)
                        && has_unclosed_brackets(&ty)
                    {
                        pending = Some(candidate.to_owned());
                        continue;
                    }
                    let fields = numeric_fields_on_line_with(candidate, &aliases);
                    if fields.is_empty()
                        && let Some(prefix) = incomplete_field_prefix(trimmed)
                    {
                        pending = Some(prefix);
                        continue;
                    }
                    for field in fields {
                        let member = if is_enum && !variant.is_empty() {
                            format!("{variant}.{field}")
                        } else {
                            field
                        };
                        found.push(format!("{relative}::{name}::{member}"));
                    }
                    continue;
                }
                if let Some((name, closed)) = tuple_struct_declaration(trimmed) {
                    for field in numeric_fields_on_line_with(trimmed, &aliases) {
                        found.push(format!("{relative}::{name}::{field}"));
                    }
                    if !closed {
                        owner = Some((false, name, indent));
                        tuple_owner = true;
                        tuple_body.clear();
                    }
                    continue;
                }
                if let Some((is_enum, name)) = type_declaration(trimmed) {
                    // 声明行**自己**也可能带载荷（`enum P { One { gain_db: f32 } }` 或
                    // `struct S { pub gain_db: f32 }` 一行写完），因此声明行同样要走一遍
                    // 字段抽取；否则这类字段对清单判据不可见（纪律 B：多行签名要看得见）。
                    let variant_here = if is_enum {
                        variant_on_declaration_line(trimmed)
                    } else {
                        String::new()
                    };
                    for field in numeric_fields_on_line_with(trimmed, &aliases) {
                        let member = if is_enum && !variant_here.is_empty() {
                            format!("{variant_here}.{field}")
                        } else {
                            field
                        };
                        found.push(format!("{relative}::{name}::{member}"));
                    }
                    owner = Some((is_enum, name, indent));
                    variant = variant_here;
                    pending = None;
                }
            }
        }
        found.sort();
        found.dedup();
        found
    }

    /// 断言：三个非有限 `f32` 都必须被 `NonFiniteValue` 拒绝，且 `field` 逐字等于 `expected`。
    fn rejects_non_finite_f32(
        expected: &'static str,
        mut check: impl FnMut(f32) -> Result<(), ModelError>,
    ) -> Result<(), String> {
        for value in NON_FINITE_F32 {
            match check(value) {
                Err(ref error) if field_of(error) == Some(expected) => {}
                other => {
                    return Err(format!(
                        "非有限 {value} 必须以 NonFiniteValue({expected}) 拒绝, 实际 {other:?}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// 同上，`f64`。
    fn rejects_non_finite_f64(
        expected: &'static str,
        mut check: impl FnMut(f64) -> Result<(), ModelError>,
    ) -> Result<(), String> {
        for value in NON_FINITE_F64 {
            match check(value) {
                Err(ref error) if field_of(error) == Some(expected) => {}
                other => {
                    return Err(format!(
                        "非有限 {value} 必须以 NonFiniteValue({expected}) 拒绝, 实际 {other:?}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// 取 `NonFiniteValue` 携带的规范字段路径。
    fn field_of(error: &ModelError) -> Option<&'static str> {
        match error {
            ModelError::NonFiniteValue { field, .. } => Some(field),
            _ => None,
        }
    }

    /// 断言结果被**指定**错误拒绝。
    fn rejects_matching(
        what: &str,
        result: Result<(), ModelError>,
        matcher: impl Fn(&ModelError) -> bool,
    ) -> Result<(), String> {
        match result {
            Err(ref error) if matcher(error) => Ok(()),
            other => Err(format!("{what} 必须被指定错误拒绝, 实际 {other:?}")),
        }
    }

    /// 断言结果被接受（有限极值必须走得通）。
    fn accepts(what: &str, result: Result<(), ModelError>) -> Result<(), String> {
        match result {
            Ok(()) => Ok(()),
            Err(error) => Err(format!("{what} 必须被接受, 实际 {error}")),
        }
    }

    fn probe_beat_import_bpm_out_of_range() -> Result<(), String> {
        let project = YebanProjectV1::default();
        // 间隔 0.01s => 6000 BPM，越界。
        match crate::beat_import::BeatImportProposal::plan_csv(&project, b"0.0\n0.01\n", "probe") {
            Err(crate::beat_import::BeatImportError::BpmOutOfRange { bpm, .. })
                if bpm > crate::project::MAX_BPM =>
            {
                Ok(())
            }
            other => Err(format!("越界速度必须被拒绝: {other:?}")),
        }
    }

    fn probe_beat_import_invalid_timestamp() -> Result<(), String> {
        let project = YebanProjectV1::default();
        match crate::beat_import::BeatImportProposal::plan_csv(&project, b"-1.0\n0.5\n", "probe") {
            Err(crate::beat_import::BeatImportError::InvalidTimestamp { value, .. })
                if value < 0.0 =>
            {
                Ok(())
            }
            other => Err(format!("负时间戳必须被拒绝: {other:?}")),
        }
    }

    fn probe_beat_import_non_monotonic() -> Result<(), String> {
        let project = YebanProjectV1::default();
        match crate::beat_import::BeatImportProposal::plan_csv(&project, b"1.0\n0.5\n", "probe") {
            Err(crate::beat_import::BeatImportError::NonMonotonic {
                previous, current, ..
            }) if previous > current => Ok(()),
            other => Err(format!("非单调时间戳必须被拒绝: {other:?}")),
        }
    }

    fn probe_beat_import_uniform_bpm() -> Result<(), String> {
        let project = YebanProjectV1::default();
        // 等间隔 0.5s => 120 BPM。
        match crate::beat_import::BeatImportProposal::plan_csv(
            &project,
            b"0.0\n0.5\n1.0\n",
            "probe",
        ) {
            Ok(proposal) if proposal.uniform_bpm == Some(120.0) => Ok(()),
            other => Err(format!("等间隔必须产出单一速度提案: {other:?}")),
        }
    }

    fn probe_midi_note_probability() -> Result<(), String> {
        for value in NON_FINITE_F32 {
            let note = MidiNote {
                probability: Some(value),
                ..MidiNote::default()
            };
            rejects_matching("非有限概率", note.validate(), |error| {
                matches!(error, ModelError::ProbabilityOutOfRange { .. })
            })?;
        }
        for bad in [1.5_f32, -0.1] {
            rejects_matching(
                "越界概率",
                MidiNote {
                    probability: Some(bad),
                    ..MidiNote::default()
                }
                .validate(),
                |error| matches!(error, ModelError::ProbabilityOutOfRange { .. }),
            )?;
        }
        for good in [0.0_f32, 0.5, 1.0] {
            accepts(
                "闭区间概率",
                MidiNote {
                    probability: Some(good),
                    ..MidiNote::default()
                }
                .validate(),
            )?;
        }
        accepts(
            "None（必然触发）",
            MidiNote {
                probability: None,
                ..MidiNote::default()
            }
            .validate(),
        )
    }

    fn probe_parameter_value() -> Result<(), String> {
        let parameter = |value| ParameterValue {
            name: "cutoff".to_owned(),
            value,
            unit: None,
        };
        rejects_non_finite_f32("device.param.value", |value| parameter(value).validate())?;
        for value in [-f32::MAX, f32::MAX] {
            accepts("设备参数有限极值", parameter(value).validate())?;
        }
        Ok(())
    }

    fn probe_macro_mapping_depth() -> Result<(), String> {
        let mapping = |depth| MacroMapping {
            target: AutomationTarget::TrackVolume {
                track_id: fixture_id(5),
            },
            depth,
        };
        rejects_non_finite_f32("macro.mapping.depth", |value| mapping(value).validate())?;
        // `#297` 裁决：深度是**目标单位**的振幅，不再是 0..=1 的归一化标量。
        // 增益的 `+6 dB` 就是 `depth = 6.0`；负振幅（反相摆动）同样合法。
        for good in [0.0_f32, 1.0, 6.0, -6.0, f32::MAX, -f32::MAX] {
            accepts("目标单位深度", mapping(good).validate())?;
        }
        Ok(())
    }

    fn probe_macro_parameter_value() -> Result<(), String> {
        let macro_parameter = |value| MacroParameter {
            name: "Brightness".to_owned(),
            value,
            mappings: Vec::new(),
        };
        for value in NON_FINITE_F32 {
            rejects_matching(
                "非有限宏位置",
                macro_parameter(value).validate(),
                |error| matches!(error, ModelError::MacroValueOutOfRange { .. }),
            )?;
        }
        for bad in [1.5_f32, -0.5] {
            rejects_matching("越界宏位置", macro_parameter(bad).validate(), |error| {
                matches!(error, ModelError::MacroValueOutOfRange { .. })
            })?;
        }
        for good in [0.0_f32, 1.0] {
            accepts("闭区间宏位置", macro_parameter(good).validate())?;
        }
        Ok(())
    }

    fn probe_automation_point_value() -> Result<(), String> {
        let point = |value| AutomationPoint {
            id: fixture_id(6),
            tick: 0,
            value,
            curve: CurveType::Linear,
        };
        rejects_non_finite_f32("automation.point.value", |value| point(value).validate())?;
        for value in [-f32::MAX, f32::MAX] {
            accepts("自动化点有限极值", point(value).validate())?;
        }
        Ok(())
    }

    fn probe_domain_min() -> Result<(), String> {
        rejects_non_finite_f32("automation.lane.domain.min", |value| {
            AutomationValueDomain::new(value, 0.0).map(|_| ())
        })?;
        let flipped = AutomationValueDomain::new(12.0, -60.0).map_err(|error| error.to_string())?;
        if (flipped.min(), flipped.max()) != (-60.0, 12.0) {
            return Err(format!(
                "端点必须按定义排序, 实际 ({}, {})",
                flipped.min(),
                flipped.max()
            ));
        }
        Ok(())
    }

    fn probe_domain_max() -> Result<(), String> {
        rejects_non_finite_f32("automation.lane.domain.max", |value| {
            AutomationValueDomain::new(0.0, value).map(|_| ())
        })
    }

    fn probe_clip_audio_gain() -> Result<(), String> {
        let asset = AssetHash::of_bytes(b"probe");
        let audio = |gain_db| ClipContent::Audio {
            asset: asset.clone(),
            gain_db,
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
        };
        rejects_non_finite_f32("clip.audio.gain_db", |value| audio(value).validate())?;
        for value in [0.0_f32, -f32::MAX, f32::MAX] {
            accepts("音频片段有限增益极值", audio(value).validate())?;
        }
        Ok(())
    }

    fn probe_audio_clip_transform_stretch() -> Result<(), String> {
        let transform = |stretch_ratio| AudioClipTransform {
            stretch_ratio,
            pitch_shift_cents: 0.0,
        };
        for value in NON_FINITE_F32 {
            rejects_matching(
                "拉伸比非有限",
                transform(value).validate(),
                |error| matches!(error, ModelError::NonFiniteValue { field, .. } if *field == "clip.audio.stretch_ratio"),
            )?;
        }
        for value in [0.0_f32, 0.24, 4.01, -1.0] {
            rejects_matching("拉伸比越界", transform(value).validate(), |error| {
                matches!(error, ModelError::AudioClipStretchOutOfRange { .. })
            })?;
        }
        for value in [0.25_f32, 1.0, 2.0, 4.0] {
            accepts("拉伸比边界", transform(value).validate())?;
        }
        Ok(())
    }

    fn probe_audio_clip_transform_pitch() -> Result<(), String> {
        let transform = |pitch_shift_cents| AudioClipTransform {
            stretch_ratio: 1.0,
            pitch_shift_cents,
        };
        for value in NON_FINITE_F32 {
            rejects_matching(
                "音高非有限",
                transform(value).validate(),
                |error| matches!(error, ModelError::NonFiniteValue { field, .. } if *field == "clip.audio.pitch_shift_cents"),
            )?;
        }
        for value in [1_200.01_f32, -1_200.01] {
            rejects_matching("音高越界", transform(value).validate(), |error| {
                matches!(error, ModelError::AudioClipPitchOutOfRange { .. })
            })?;
        }
        for value in [-1_200.0_f32, 0.0, 1_200.0] {
            accepts("音高边界", transform(value).validate())?;
        }
        Ok(())
    }

    fn probe_set_clip_audio_transform_old() -> Result<(), String> {
        let (mut doc, audio_clip) = numeric_fixture_with_audio_gain();
        for value in NON_FINITE_F32 {
            for op in [
                Op::SetClipAudioTransform {
                    clip_id: audio_clip,
                    old_stretch_ratio: value,
                    old_pitch_shift_cents: 0.0,
                    new_stretch_ratio: 2.0,
                    new_pitch_shift_cents: 0.0,
                },
                Op::SetClipAudioTransform {
                    clip_id: audio_clip,
                    old_stretch_ratio: 1.0,
                    old_pitch_shift_cents: value,
                    new_stretch_ratio: 2.0,
                    new_pitch_shift_cents: 0.0,
                },
            ] {
                match apply_rejected(&mut doc, &op, "SetClipAudioTransform(old 非有限)") {
                    Ok(ModelError::OpStateMismatch { .. }) => {}
                    Ok(other) => {
                        return Err(format!(
                            "非有限旧弹性参数必须报 OpStateMismatch, 实际 {other:?}"
                        ));
                    }
                    Err(reason) => return Err(reason),
                }
            }
        }
        Ok(())
    }

    fn probe_set_clip_audio_transform_new() -> Result<(), String> {
        for value in [0.0_f32, 0.24, 4.01] {
            let (mut doc, audio_clip) = numeric_fixture_with_audio_gain();
            let op = Op::SetClipAudioTransform {
                clip_id: audio_clip,
                old_stretch_ratio: 1.0,
                old_pitch_shift_cents: 0.0,
                new_stretch_ratio: value,
                new_pitch_shift_cents: 0.0,
            };
            match apply_rejected(&mut doc, &op, "SetClipAudioTransform(new 拉伸越界)") {
                Ok(ModelError::AudioClipStretchOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "拉伸比越界必须报 AudioClipStretchOutOfRange, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for value in [1_200.01_f32, -1_200.01] {
            let (mut doc, audio_clip) = numeric_fixture_with_audio_gain();
            let op = Op::SetClipAudioTransform {
                clip_id: audio_clip,
                old_stretch_ratio: 1.0,
                old_pitch_shift_cents: 0.0,
                new_stretch_ratio: 1.0,
                new_pitch_shift_cents: value,
            };
            match apply_rejected(&mut doc, &op, "SetClipAudioTransform(new 音高越界)") {
                Ok(ModelError::AudioClipPitchOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "音高越界必须报 AudioClipPitchOutOfRange, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for (stretch, pitch) in [(0.25_f32, -1_200.0_f32), (4.0, 1_200.0)] {
            let (mut doc, audio_clip) = numeric_fixture_with_audio_gain();
            let op = Op::SetClipAudioTransform {
                clip_id: audio_clip,
                old_stretch_ratio: 1.0,
                old_pitch_shift_cents: 0.0,
                new_stretch_ratio: stretch,
                new_pitch_shift_cents: pitch,
            };
            apply_accepted(&mut doc, &op, "SetClipAudioTransform(边界)")?;
        }
        Ok(())
    }

    fn probe_track_volume_db() -> Result<(), String> {
        let track = |volume_db| TrackV3 {
            volume_db,
            ..midi_track(fixture_id(1))
        };
        rejects_non_finite_f32("track.volume_db", |value| track(value).validate())?;
        for value in [0.0_f32, -f32::MAX, f32::MAX] {
            accepts("音轨音量有限极值", track(value).validate())?;
        }
        Ok(())
    }

    fn probe_track_pan() -> Result<(), String> {
        let track = |pan| TrackV3 {
            pan,
            ..midi_track(fixture_id(1))
        };
        rejects_non_finite_f32("track.pan", |value| track(value).validate())?;
        for bad in [1.5_f32, -1.5, 2.0] {
            rejects_matching("声相越界", track(bad).validate(), |error| {
                matches!(error, ModelError::PanOutOfRange { .. })
            })?;
        }
        for edge in [-1.0_f32, -0.5, 0.0, 1.0] {
            accepts("闭区间声相端点", track(edge).validate())?;
        }
        Ok(())
    }

    fn probe_lane_chain_pan() -> Result<(), String> {
        let track = |pan| TrackV3 {
            lane_chains: vec![LaneChainDef {
                keys: vec![42],
                name: "hats".to_owned(),
                devices: Vec::new(),
                pan,
                gain_db: None,
            }],
            ..midi_track(fixture_id(1))
        };
        rejects_non_finite_f32("track.lane_chains.pan", |value| {
            track(Some(value)).validate()
        })?;
        for bad in [1.5_f32, -1.5, 2.0] {
            rejects_matching(
                "逐件链声相越界",
                track(Some(bad)).validate(),
                |error| matches!(error, ModelError::LaneChainPanOutOfRange { .. }),
            )?;
        }
        accepts("None（居中）", track(None).validate())?;
        for edge in [-1.0_f32, -0.5, 0.0, 1.0] {
            accepts("闭区间声相端点", track(Some(edge)).validate())?;
        }
        Ok(())
    }

    fn probe_lane_chain_gain_db() -> Result<(), String> {
        let track = |gain_db| TrackV3 {
            lane_chains: vec![LaneChainDef {
                keys: vec![42],
                name: "hats".to_owned(),
                devices: Vec::new(),
                pan: None,
                gain_db,
            }],
            ..midi_track(fixture_id(1))
        };
        rejects_non_finite_f32("track.lane_chains.gain_db", |value| {
            track(Some(value)).validate()
        })?;
        for bad in [24.5_f32, -60.5, 96.0] {
            rejects_matching(
                "逐件链增益越界",
                track(Some(bad)).validate(),
                |error| matches!(error, ModelError::LaneChainGainOutOfRange { .. }),
            )?;
        }
        accepts("None（不覆盖）", track(None).validate())?;
        for edge in [-60.0_f32, 0.0, 24.0] {
            accepts("闭区间增益端点", track(Some(edge)).validate())?;
        }
        Ok(())
    }

    fn probe_track_tune_offset_cents() -> Result<(), String> {
        let track = |tune_offset_cents| TrackV3 {
            tune_offset_cents,
            ..midi_track(fixture_id(1))
        };
        rejects_non_finite_f64("track.tune_offset_cents", |value| {
            track(Some(value)).validate()
        })?;
        for bad in [100.5_f64, -100.5, 200.0] {
            rejects_matching("调律偏移越界", track(Some(bad)).validate(), |error| {
                matches!(error, ModelError::TrackTuneOutOfRange { .. })
            })?;
        }
        accepts("None（无偏移）", track(None).validate())?;
        for edge in [-100.0_f64, 0.0, 100.0] {
            accepts("闭区间调律端点", track(Some(edge)).validate())?;
        }
        Ok(())
    }

    fn probe_scene_tempo() -> Result<(), String> {
        let scene = |tempo| SceneV3 {
            id: fixture_id(4),
            name: "Verse".to_owned(),
            tempo,
            color: None,
            slots: Default::default(),
        };
        rejects_non_finite_f64("scene.tempo", |value| scene(Some(value)).validate())?;
        for bad in [19.9_f64, 999.5, 0.0, -120.0] {
            rejects_matching("速度越界", scene(Some(bad)).validate(), |error| {
                matches!(error, ModelError::BpmOutOfRange { .. })
            })?;
        }
        accepts("None（跟随工程速度）", scene(None).validate())?;
        for good in [MIN_BPM, 120.0, MAX_BPM] {
            accepts("闭区间速度端点", scene(Some(good)).validate())?;
        }
        Ok(())
    }

    fn probe_preset_send_gain() -> Result<(), String> {
        use crate::preset::PresetSend;
        let mut preset = minimal_preset();
        preset.sends = vec![PresetSend {
            aux: "Room".to_owned(),
            gain_db: Some(f32::NAN),
            effect: None,
        }];
        if preset.validate().is_ok() {
            return Err("发送增益 NaN 必须被 Preset::validate 拒绝".to_owned());
        }
        preset.sends[0].gain_db = Some(-14.0);
        preset
            .validate()
            .map_err(|error| format!("有限发送增益必须被接受，实际 {error}"))?;
        preset.sends[0].gain_db = None;
        preset
            .validate()
            .map_err(|error| format!("缺省发送增益（None=单位增益）必须被接受，实际 {error}"))?;
        Ok(())
    }

    fn probe_preset_reverb_fields() -> Result<(), String> {
        use crate::preset::PresetReverb;
        let good = PresetReverb {
            reverb_size: 0.5,
            reverb_damp: 0.5,
            reverb_wet: 0.3,
            reverb_predelay_s: 0.02,
        };
        let mut preset = minimal_preset();
        preset.reverb = Some(good);
        preset
            .validate()
            .map_err(|error| format!("有限混响参数必须被接受，实际 {error}"))?;
        for bad in [
            PresetReverb {
                reverb_size: f32::NAN,
                ..good
            },
            PresetReverb {
                reverb_damp: f32::INFINITY,
                ..good
            },
            PresetReverb {
                reverb_wet: f32::NEG_INFINITY,
                ..good
            },
            PresetReverb {
                reverb_predelay_s: f32::NAN,
                ..good
            },
        ] {
            preset.reverb = Some(bad);
            if preset.validate().is_ok() {
                return Err("非有限混响参数必须被 Preset::validate 拒绝".to_owned());
            }
        }
        Ok(())
    }

    fn probe_preset_convolution_fields() -> Result<(), String> {
        use crate::preset::PresetConvolution;
        let good = PresetConvolution {
            conv_predelay_s: 0.01,
            conv_dry: 0.8,
            conv_wet: 0.2,
            conv_ir_gain_db: -3.0,
            conv_ir_decay_s: Some(1.5),
        };
        let mut preset = minimal_preset();
        preset.convolution = Some(good);
        preset
            .validate()
            .map_err(|error| format!("有限卷积参数必须被接受，实际 {error}"))?;
        preset.convolution = Some(PresetConvolution {
            conv_ir_decay_s: None,
            ..good
        });
        preset
            .validate()
            .map_err(|error| format!("缺省 IR 衰减（None）必须被接受，实际 {error}"))?;
        for bad in [
            PresetConvolution {
                conv_predelay_s: f32::NAN,
                ..good
            },
            PresetConvolution {
                conv_dry: f32::INFINITY,
                ..good
            },
            PresetConvolution {
                conv_wet: f32::NEG_INFINITY,
                ..good
            },
            PresetConvolution {
                conv_ir_gain_db: f32::NAN,
                ..good
            },
            PresetConvolution {
                conv_ir_decay_s: Some(f32::INFINITY),
                ..good
            },
        ] {
            preset.convolution = Some(bad);
            if preset.validate().is_ok() {
                return Err("非有限卷积参数必须被 Preset::validate 拒绝".to_owned());
            }
        }
        Ok(())
    }

    fn probe_routing_edge_gain() -> Result<(), String> {
        let edge = |gain_db| RoutingEdge {
            id: fixture_id(3),
            source_node: fixture_id(1),
            destination_node: fixture_id(2),
            kind: RoutingKind::TrackToBus,
            gain_db,
            source_lane: None,
            dest_lane: None,
        };
        rejects_non_finite_f32("routing.edge.gain_db", |value| edge(Some(value)).validate())?;
        accepts("None（单位增益）", edge(None).validate())?;
        for value in [-f32::MAX, f32::MAX] {
            accepts("路由增益有限极值", edge(Some(value)).validate())?;
        }
        Ok(())
    }

    fn probe_project_bpm() -> Result<(), String> {
        let project = |bpm| YebanProjectV1 {
            bpm,
            ..YebanProjectV1::default()
        };
        rejects_non_finite_f64("bpm", |value| project(value).validate())?;
        for bad in [19.9_f64, 999.5, 0.0, -120.0] {
            rejects_matching("bpm 越界", project(bad).validate(), |error| {
                matches!(error, ModelError::BpmOutOfRange { .. })
            })?;
        }
        for good in [MIN_BPM, 120.0, MAX_BPM] {
            accepts("闭区间 bpm 端点", project(good).validate())?;
        }
        Ok(())
    }

    /// `TempoMap::base_bpm`（`#339`）：病态基准速度让**两个方向**都没有答案；
    /// 合法值在无变速时与恒定速度的正向换算一致。
    fn probe_tempo_map_base_bpm() -> Result<(), String> {
        for bad in NON_FINITE_F64.into_iter().chain([0.0, -120.0]) {
            let tempo = crate::time_math::TempoMap::constant(bad);
            if tempo.frames_at_tick(960, crate::PPQ, 48_000).is_some() {
                return Err(format!("病态基准速度 {bad} 必须没有帧换算"));
            }
            if tempo.ticks_at_frame(48_000, crate::PPQ, 48_000).is_some() {
                return Err(format!("病态基准速度 {bad} 必须没有反向换算"));
            }
        }
        let tempo = crate::time_math::TempoMap::constant(120.0);
        if tempo.frames_at_tick(960, crate::PPQ, 48_000) != Some(24_000) {
            return Err("120 BPM 下 tick 960 必须是 24 000 帧".to_owned());
        }
        Ok(())
    }

    fn probe_compiled_automation_lane() -> Result<(), String> {
        let mut lane = crate::project::AutomationLane::implicit(
            crate::project::AutomationTarget::TrackVolume {
                track_id: EntityId::new(),
            },
        );
        let id = EntityId::new();
        lane.points.insert(
            id,
            crate::project::AutomationPoint {
                id,
                tick: 960,
                value: -6.0,
                curve: crate::project::CurveType::Linear,
            },
        );
        let mut compiled = crate::automation::CompiledAutomationLane::from_lane(&lane);
        for t in [0u64, 480, 960, 1920] {
            let a = lane.value_at(t).map(f32::to_bits);
            let b = compiled.value_at(t).map(f32::to_bits);
            if a != b {
                return Err(format!("CompiledAutomationLane mismatch at tick {t}"));
            }
        }
        Ok(())
    }

    fn probe_tempo_map_segment_prefix() -> Result<(), String> {
        // 前缀表是派生缓存：答案必须与线性实现逐位相同，且克隆不改变答案。
        let mut points = std::collections::BTreeMap::new();
        points.insert(960u64, 240.0);
        let tempo = crate::time_math::TempoMap::new(120.0, points);
        if tempo.frames_at_tick(1_920, crate::PPQ, 48_000) != Some(36_000) {
            return Err("前缀表：tick 1920 必须是 36 000 帧".to_owned());
        }
        if tempo.micros_at_tick(1_920, crate::PPQ) != Some(750_000) {
            return Err("前缀表：tick 1920 必须是 750 000 微秒".to_owned());
        }
        if tempo.ticks_at_frame(36_000, crate::PPQ, 48_000) != Some(1_920) {
            return Err("前缀表：36 000 帧必须是 tick 1920".to_owned());
        }
        let clone = tempo.clone();
        if clone.frames_at_tick(1_920, crate::PPQ, 48_000) != Some(36_000) {
            return Err("克隆的映射答案必须与原映射相同".to_owned());
        }
        Ok(())
    }

    /// Op 探针夹具：一条主总线音轨（含一个设备参数与一个宏）+ 一条路由边。
    #[derive(Clone, Copy)]
    struct NumericFixture {
        master: EntityId,
        edge: EntityId,
        point: EntityId,
    }

    fn minimal_preset() -> crate::preset::Preset {
        crate::preset::Preset {
            format: crate::preset::PRESET_FORMAT_VERSION,
            id: "sys:salamander-grand:piano-warm-room".to_owned(),
            name: "Piano Warm Room".to_owned(),
            instrument: "salamander-grand".to_owned(),
            instrument_sfz: crate::preset::instrument_sfz_path("salamander-grand")
                .expect("工厂乐器有 SFZ 路径")
                .to_owned(),
            scope: crate::preset::PresetScope::Instrument,
            author: String::new(),
            version: "1.0.0".to_owned(),
            draft: true,
            strip: serde_json::json!({"input_gain_db": 0.0}),
            saturation: None,
            reverb: None,
            convolution: None,
            delay: None,
            sends: Vec::new(),
            aux: None,
            mix: None,
            macros: Vec::new(),
            cc: BTreeMap::new(),
            devices: Vec::new(),
        }
    }

    fn numeric_fixture() -> (YebanProjectV1, NumericFixture) {
        let master = fixture_id(901);
        let edge_id = fixture_id(902);
        let doc = YebanProjectV1 {
            master_bus_track_id: master,
            tracks: BTreeMap::from([(
                master,
                TrackV3 {
                    id: master,
                    name: "Master".to_owned(),
                    kind: TrackKind::Master,
                    volume_db: -6.0,
                    pan: 0.0,
                    devices: vec![DeviceDefinition {
                        id: fixture_id(903),
                        name: "Synth".to_owned(),
                        params: vec![ParameterValue {
                            name: "cutoff".to_owned(),
                            value: 1200.0,
                            unit: None,
                        }],
                        ..DeviceDefinition::default()
                    }],
                    macros: vec![MacroParameter {
                        name: "Brightness".to_owned(),
                        value: 0.5,
                        mappings: Vec::new(),
                    }],
                    ..TrackV3::default()
                },
            )]),
            routing_graph: RoutingGraph {
                nodes: vec![master],
                edges: BTreeMap::from([(
                    edge_id,
                    RoutingEdge {
                        id: edge_id,
                        source_node: master,
                        destination_node: master,
                        // 探针只需要一条合法的路由边做增益写入；自环用侧链形状
                        // （键输入不参与音频判环），避免探针夹具本身成环。
                        kind: RoutingKind::Sidechain,
                        gain_db: None,
                        source_lane: None,
                        dest_lane: None,
                    },
                )]),
            },
            ..YebanProjectV1::default()
        };
        assert_eq!(doc.validate(), Ok(()), "Op 探针夹具必须是合法文档");
        let fixture = NumericFixture {
            master,
            edge: edge_id,
            point: fixture_id(904),
        };
        (doc, fixture)
    }

    /// 在 [`numeric_fixture`] 上加一条**音频片段**（`SetClipGain` 探针专用）。
    ///
    /// ⚠ 不并进 `numeric_fixture` 本体：那两条"被拒之后片段池必须为空"的判据
    /// 直接读它的 `clip_pool`（并进共享夹具会让它们红）。
    fn numeric_fixture_with_audio_gain() -> (YebanProjectV1, EntityId) {
        let (mut doc, _) = numeric_fixture();
        let audio_clip = fixture_id(905);
        doc.clip_pool.insert(
            audio_clip,
            ClipPoolEntry {
                id: audio_clip,
                name: "Gain".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::of_bytes(b"numeric-gain"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );
        (doc, audio_clip)
    }

    /// 在 [`numeric_fixture`] 上加一条**MIDI 片段 + 一个音符**
    /// （`SetNoteExpression` 探针专用）。
    ///
    /// ⚠ 不并进 `numeric_fixture` 本体：本文件有多条判据直接读它的 `tracks` /
    /// `clip_pool`（"被拒之后片段池必须为空"之类），并进共享夹具会让它们红
    /// （同 [`numeric_fixture_with_audio_gain`] 的理由）。
    fn numeric_fixture_with_note() -> (YebanProjectV1, EntityId, EntityId, EntityId) {
        let (mut doc, _) = numeric_fixture();
        let track = fixture_id(906);
        let clip = fixture_id(907);
        let note = fixture_id(908);
        doc.tracks.insert(
            track,
            TrackV3 {
                id: track,
                name: "Notes".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
        doc.clip_pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: "Notes".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::from([(note, MidiNote::new(note, 0, 60, 480))]),
                },
            },
        );
        (doc, track, clip, note)
    }

    /// 施加 `op` 并断言它被拒绝、文档逐字节不动、且被拒之后文档仍合法。
    fn apply_rejected(
        doc: &mut YebanProjectV1,
        op: &Op,
        label: &str,
    ) -> Result<ModelError, String> {
        let before = serde_json::to_vec(doc).map_err(|error| error.to_string())?;
        let Err(error) = op.apply(doc) else {
            return Err(format!("{label}: 必须被拒绝, 却成功了"));
        };
        let after = serde_json::to_vec(doc).map_err(|error| error.to_string())?;
        if before != after {
            return Err(format!("{label}: 被拒之后文档必须逐字节不动"));
        }
        doc.validate()
            .map_err(|error| format!("{label}: 被拒之后文档必须仍合法: {error}"))?;
        Ok(error)
    }

    /// 施加 `op` 并断言它被接受、且接受之后文档仍合法。
    fn apply_accepted(doc: &mut YebanProjectV1, op: &Op, label: &str) -> Result<(), String> {
        op.apply(doc)
            .map_err(|error| format!("{label}: 必须被接受, 实际 {error}"))?;
        doc.validate()
            .map_err(|error| format!("{label}: 接受之后文档必须仍合法: {error}"))
    }

    fn probe_set_param_old() -> Result<(), String> {
        let (mut doc, f) = numeric_fixture();
        for value in NON_FINITE_F32 {
            let op = Op::SetParam {
                target: AutomationTarget::TrackVolume { track_id: f.master },
                old_val: value,
                new_val: -6.0,
            };
            match apply_rejected(&mut doc, &op, "SetParam(old_val 非有限)") {
                Ok(ModelError::OpStateMismatch { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "旧值只做逐位比较, 非有限旧值必须报 OpStateMismatch, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        Ok(())
    }

    fn probe_set_param_new() -> Result<(), String> {
        // ① 音量目标：非有限拒绝（field = "param.value"），标称域 [-60, 12]
        // 端点及域内值接受，域外响亮拒绝（T-FIX-712）。
        let (mut doc, f) = numeric_fixture();
        let volume = |new_val| Op::SetParam {
            target: AutomationTarget::TrackVolume { track_id: f.master },
            old_val: -6.0,
            new_val,
        };
        for value in NON_FINITE_F32 {
            match apply_rejected(&mut doc, &volume(value), "SetParam(音量非有限)") {
                Ok(ModelError::NonFiniteValue {
                    field: "param.value",
                    ..
                }) => {}
                Ok(other) => {
                    return Err(format!(
                        "音量非有限必须报 NonFiniteValue(\"param.value\"), 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for value in [-60.0, 0.0, 12.0] {
            let (mut doc, f) = numeric_fixture();
            let op = Op::SetParam {
                target: AutomationTarget::TrackVolume { track_id: f.master },
                old_val: -6.0,
                new_val: value,
            };
            apply_accepted(&mut doc, &op, "SetParam(音量标称域端点)")?;
        }
        for value in [-100.0, 100.0] {
            let (mut doc, f) = numeric_fixture();
            let op = Op::SetParam {
                target: AutomationTarget::TrackVolume { track_id: f.master },
                old_val: -6.0,
                new_val: value,
            };
            match apply_rejected(&mut doc, &op, "SetParam(音量越界)") {
                Ok(ModelError::GainOutOfRange { .. }) => {}
                Ok(other) => return Err(format!("音量越界必须报 GainOutOfRange, 实际 {other:?}")),
                Err(reason) => return Err(reason),
            }
        }

        // ② 声相目标：非有限与越界都拒绝，闭区间端点接受。
        let (mut doc, f) = numeric_fixture();
        let pan = |new_val| Op::SetParam {
            target: AutomationTarget::TrackPan { track_id: f.master },
            old_val: 0.0,
            new_val,
        };
        for value in NON_FINITE_F32 {
            match apply_rejected(&mut doc, &pan(value), "SetParam(声相非有限)") {
                Ok(ModelError::NonFiniteValue {
                    field: "param.value",
                    ..
                }) => {}
                Ok(other) => {
                    return Err(format!(
                        "声相非有限必须报 NonFiniteValue(\"param.value\"), 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for bad in [1.5_f32, -1.5, 2.0] {
            match apply_rejected(&mut doc, &pan(bad), "SetParam(声相越界)") {
                Ok(ModelError::PanOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!("声相 {bad} 必须报 PanOutOfRange, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        for edge in [-1.0_f32, 0.0, 1.0] {
            let (mut doc, f) = numeric_fixture();
            let op = Op::SetParam {
                target: AutomationTarget::TrackPan { track_id: f.master },
                old_val: 0.0,
                new_val: edge,
            };
            apply_accepted(&mut doc, &op, "SetParam(声相端点)")?;
        }

        // ③ 宏目标：非有限先被有限性判据拦下（field = "param.value"），
        //    有限越界才报 MacroValueOutOfRange（`validate_param_value` 的先后顺序即口径）。
        let (mut doc, f) = numeric_fixture();
        let macro_target = |new_val| Op::SetParam {
            target: AutomationTarget::Macro {
                track_id: f.master,
                macro_index: 0,
            },
            old_val: 0.5,
            new_val,
        };
        for value in NON_FINITE_F32 {
            match apply_rejected(&mut doc, &macro_target(value), "SetParam(宏非有限)") {
                Ok(ModelError::NonFiniteValue {
                    field: "param.value",
                    ..
                }) => {}
                Ok(other) => {
                    return Err(format!(
                        "宏位置非有限必须报 NonFiniteValue(\"param.value\"), 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for bad in [1.5_f32, -0.5] {
            match apply_rejected(&mut doc, &macro_target(bad), "SetParam(宏越界)") {
                Ok(ModelError::MacroValueOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "宏位置 {bad} 必须报 MacroValueOutOfRange, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }

        // ④ 设备参数目标：非有限拒绝，取值域模型不可知 ⇒ 有限极值接受。
        let (mut doc, f) = numeric_fixture();
        let device = |new_val| Op::SetParam {
            target: AutomationTarget::DeviceParam {
                track_id: f.master,
                slot_index: 0,
                param_index: 0,
            },
            old_val: 1200.0,
            new_val,
        };
        for value in NON_FINITE_F32 {
            match apply_rejected(&mut doc, &device(value), "SetParam(设备参数非有限)") {
                Ok(ModelError::NonFiniteValue {
                    field: "param.value",
                    ..
                }) => {}
                Ok(other) => {
                    return Err(format!(
                        "设备参数非有限必须报 NonFiniteValue(\"param.value\"), 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for value in [-f32::MAX, f32::MAX] {
            let (mut doc, f) = numeric_fixture();
            let op = Op::SetParam {
                target: AutomationTarget::DeviceParam {
                    track_id: f.master,
                    slot_index: 0,
                    param_index: 0,
                },
                old_val: 1200.0,
                new_val: value,
            };
            apply_accepted(&mut doc, &op, "SetParam(设备参数极值)")?;
        }

        // ⑤ 发送增益必须继续走 SetRoutingGain（Option 语义不可经 SetParam 破坏）。
        let (mut doc, f) = numeric_fixture();
        let send = Op::SetParam {
            target: AutomationTarget::SendGain {
                track_id: f.master,
                edge_id: f.edge,
            },
            old_val: 0.0,
            new_val: -3.0,
        };
        match apply_rejected(&mut doc, &send, "SetParam(SendGain)") {
            Ok(ModelError::AutomationTargetNotApplicable { .. }) => Ok(()),
            Ok(other) => Err(format!(
                "SendGain 必须报 AutomationTargetNotApplicable, 实际 {other:?}"
            )),
            Err(reason) => Err(reason),
        }
    }

    fn probe_set_tempo_old() -> Result<(), String> {
        let (mut doc, _f) = numeric_fixture();
        for value in NON_FINITE_F64 {
            let op = Op::SetTempo {
                old_bpm: value,
                new_bpm: 130.0,
            };
            match apply_rejected(&mut doc, &op, "SetTempo(old_bpm 非有限)") {
                Ok(ModelError::OpStateMismatch { .. }) => {}
                Ok(other) => {
                    return Err(format!("非有限旧值必须报 OpStateMismatch, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        // 有限但**不等于文档现值**的旧值也必须被拒（陈旧载荷）。
        let op = Op::SetTempo {
            old_bpm: 121.0,
            new_bpm: 130.0,
        };
        match apply_rejected(&mut doc, &op, "SetTempo(old_bpm 陈旧)") {
            Ok(ModelError::OpStateMismatch { .. }) => Ok(()),
            Ok(other) => Err(format!("陈旧旧值必须报 OpStateMismatch, 实际 {other:?}")),
            Err(reason) => Err(reason),
        }
    }

    fn probe_set_tempo_new() -> Result<(), String> {
        let (mut doc, _f) = numeric_fixture();
        let default_bpm = crate::project::DEFAULT_BPM;
        for value in NON_FINITE_F64 {
            let op = Op::SetTempo {
                old_bpm: default_bpm,
                new_bpm: value,
            };
            match apply_rejected(&mut doc, &op, "SetTempo(new_bpm 非有限)") {
                Ok(ModelError::BpmOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!("非有限新值必须报 BpmOutOfRange, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        // 区间外两侧都被拒。
        for value in [MIN_BPM - 1.0, MAX_BPM + 1.0, 0.0, -1.0] {
            let op = Op::SetTempo {
                old_bpm: default_bpm,
                new_bpm: value,
            };
            match apply_rejected(&mut doc, &op, "SetTempo(new_bpm 越界)") {
                Ok(ModelError::BpmOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!("越界新值必须报 BpmOutOfRange, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        // 区间**端点**必须被接受（不是开区间）。
        for value in [MIN_BPM, MAX_BPM] {
            let mut probe = numeric_fixture().0;
            let op = Op::SetTempo {
                old_bpm: default_bpm,
                new_bpm: value,
            };
            op.apply(&mut probe)
                .map_err(|error| format!("端点 {value} 必须被接受, 实际 {error:?}"))?;
            if probe.bpm != value {
                return Err(format!("端点 {value} 必须被写进文档"));
            }
        }
        Ok(())
    }

    fn probe_set_track_tune_old() -> Result<(), String> {
        let (mut doc, f) = numeric_fixture();
        for value in NON_FINITE_F64 {
            let op = Op::SetTrackTune {
                track_id: f.master,
                old_tune_cents: value,
                new_tune_cents: -100.0,
            };
            match apply_rejected(&mut doc, &op, "SetTrackTune(old_tune_cents 非有限)") {
                Ok(ModelError::OpStateMismatch { .. }) => {}
                Ok(other) => {
                    return Err(format!("非有限旧值必须报 OpStateMismatch, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        // 有限但**不等于文档现值**的旧值也必须被拒（陈旧载荷；夹具轨无偏移 ⇒ 现值 0.0）。
        let op = Op::SetTrackTune {
            track_id: f.master,
            old_tune_cents: 1.0,
            new_tune_cents: -100.0,
        };
        match apply_rejected(&mut doc, &op, "SetTrackTune(old_tune_cents 陈旧)") {
            Ok(ModelError::OpStateMismatch { .. }) => Ok(()),
            Ok(other) => Err(format!("陈旧旧值必须报 OpStateMismatch, 实际 {other:?}")),
            Err(reason) => Err(reason),
        }
    }

    fn probe_set_track_tune_new() -> Result<(), String> {
        let (mut doc, f) = numeric_fixture();
        let max = crate::music::TRACK_TUNE_MAX_ABS_CENTS;
        for value in NON_FINITE_F64 {
            let op = Op::SetTrackTune {
                track_id: f.master,
                old_tune_cents: 0.0,
                new_tune_cents: value,
            };
            match apply_rejected(&mut doc, &op, "SetTrackTune(new_tune_cents 非有限)") {
                Ok(ModelError::TrackTuneOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "非有限新值必须报 TrackTuneOutOfRange, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        // 区间外两侧都被拒。
        for value in [max + 0.5, -max - 0.5, 200.0] {
            let op = Op::SetTrackTune {
                track_id: f.master,
                old_tune_cents: 0.0,
                new_tune_cents: value,
            };
            match apply_rejected(&mut doc, &op, "SetTrackTune(new_tune_cents 越界)") {
                Ok(ModelError::TrackTuneOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "越界新值必须报 TrackTuneOutOfRange, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        // 区间**端点**必须被接受（不是开区间）。
        for value in [-max, max] {
            let (mut probe, fx) = numeric_fixture();
            let op = Op::SetTrackTune {
                track_id: fx.master,
                old_tune_cents: 0.0,
                new_tune_cents: value,
            };
            op.apply(&mut probe)
                .map_err(|error| format!("端点 {value} 必须被接受, 实际 {error:?}"))?;
            let written = probe
                .track(&fx.master)
                .map_err(|error| format!("端点 {value} 写后读轨失败: {error:?}"))?
                .tune_offset_cents;
            if written != Some(value) {
                return Err(format!("端点 {value} 必须被写进文档, 实际 {written:?}"));
            }
        }
        Ok(())
    }

    fn probe_set_tempo_point_old() -> Result<(), String> {
        let (mut doc, _f) = numeric_fixture();
        for value in NON_FINITE_F64 {
            let op = Op::SetTempoPoint {
                tick: 960,
                old_bpm: Some(value),
                new_bpm: Some(130.0),
            };
            match apply_rejected(&mut doc, &op, "SetTempoPoint(old_bpm 非有限)") {
                Ok(ModelError::OpStateMismatch { .. }) => {}
                Ok(other) => {
                    return Err(format!("非有限旧值必须报 OpStateMismatch, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        Ok(())
    }

    fn probe_set_tempo_point_new() -> Result<(), String> {
        let (mut doc, _f) = numeric_fixture();
        for value in NON_FINITE_F64 {
            let op = Op::SetTempoPoint {
                tick: 960,
                old_bpm: None,
                new_bpm: Some(value),
            };
            match apply_rejected(&mut doc, &op, "SetTempoPoint(new_bpm 非有限)") {
                Ok(ModelError::NonFiniteValue {
                    field: "tempo_map.bpm",
                    ..
                }) => {}
                Ok(other) => {
                    return Err(format!("非有限新值必须报 NonFiniteValue, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        for value in [MIN_BPM - 1.0, MAX_BPM + 1.0, 0.0, -1.0] {
            let op = Op::SetTempoPoint {
                tick: 960,
                old_bpm: None,
                new_bpm: Some(value),
            };
            match apply_rejected(&mut doc, &op, "SetTempoPoint(new_bpm 越界)") {
                Ok(ModelError::BpmOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!("越界新值必须报 BpmOutOfRange, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        for value in [MIN_BPM, MAX_BPM] {
            let mut probe = numeric_fixture().0;
            let op = Op::SetTempoPoint {
                tick: 960,
                old_bpm: None,
                new_bpm: Some(value),
            };
            op.apply(&mut probe)
                .map_err(|error| format!("端点 {value} 必须被接受, 实际 {error:?}"))?;
            if probe.tempo_map.get(&960) != Some(&value) {
                return Err(format!("端点 {value} 必须被写进文档"));
            }
        }
        Ok(())
    }

    fn probe_set_macro_old() -> Result<(), String> {
        let (mut doc, f) = numeric_fixture();
        for value in NON_FINITE_F32 {
            let op = Op::SetMacro {
                track_id: f.master,
                macro_index: 0,
                old_val: value,
                new_val: 0.5,
            };
            match apply_rejected(&mut doc, &op, "SetMacro(old_val 非有限)") {
                Ok(ModelError::OpStateMismatch { .. }) => {}
                Ok(other) => {
                    return Err(format!("非有限旧值必须报 OpStateMismatch, 实际 {other:?}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        Ok(())
    }

    fn probe_set_macro_new() -> Result<(), String> {
        let (mut doc, f) = numeric_fixture();
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.5, -0.5] {
            let op = Op::SetMacro {
                track_id: f.master,
                macro_index: 0,
                old_val: 0.5,
                new_val: bad,
            };
            match apply_rejected(&mut doc, &op, "SetMacro(新值)") {
                Ok(ModelError::MacroValueOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "宏新值 {bad} 必须报 MacroValueOutOfRange, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for good in [0.0_f32, 1.0] {
            let (mut doc, f) = numeric_fixture();
            let op = Op::SetMacro {
                track_id: f.master,
                macro_index: 0,
                old_val: 0.5,
                new_val: good,
            };
            apply_accepted(&mut doc, &op, "SetMacro(闭区间端点)")?;
        }
        Ok(())
    }

    fn probe_set_routing_gain_old() -> Result<(), String> {
        let (mut doc, f) = numeric_fixture();
        for value in NON_FINITE_F32 {
            let op = Op::SetRoutingGain {
                edge_id: f.edge,
                old_gain_db: Some(value),
                new_gain_db: Some(-3.0),
            };
            match apply_rejected(&mut doc, &op, "SetRoutingGain(old 非有限)") {
                Ok(ModelError::OpStateMismatch { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "非有限旧增益必须报 OpStateMismatch, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        Ok(())
    }

    fn probe_set_routing_gain_new() -> Result<(), String> {
        let (mut doc, f) = numeric_fixture();
        for value in NON_FINITE_F32 {
            let op = Op::SetRoutingGain {
                edge_id: f.edge,
                old_gain_db: None,
                new_gain_db: Some(value),
            };
            match apply_rejected(&mut doc, &op, "SetRoutingGain(new 非有限)") {
                Ok(ModelError::NonFiniteValue {
                    field: "routing.edge.gain_db",
                    ..
                }) => {}
                Ok(other) => {
                    return Err(format!(
                        "非有限新增益必须报 NonFiniteValue(\"routing.edge.gain_db\"), 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for value in [
            None,
            Some(-f32::MAX),
            Some(f32::MAX),
            Some(-60.0),
            Some(12.0),
        ] {
            let (mut doc, f) = numeric_fixture();
            let op = Op::SetRoutingGain {
                edge_id: f.edge,
                old_gain_db: None,
                new_gain_db: value,
            };
            apply_accepted(&mut doc, &op, "SetRoutingGain(有限或 None)")?;
        }
        Ok(())
    }

    /// `SetClipGain` 的**旧值**：只做逐位比较（NaN 与 `-0.0` 都不可能等于文档现值）。
    fn probe_set_clip_gain_old() -> Result<(), String> {
        let (mut doc, audio_clip) = numeric_fixture_with_audio_gain();
        for value in NON_FINITE_F32 {
            let op = Op::SetClipGain {
                clip_id: audio_clip,
                old_gain_db: value,
                new_gain_db: -3.0,
            };
            match apply_rejected(&mut doc, &op, "SetClipGain(old 非有限)") {
                Ok(ModelError::OpStateMismatch { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "非有限旧增益必须报 OpStateMismatch, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        // 数值相等但**位不同**：`-0.0` != `+0.0`（逐位，⛔ 不是 `==`）。
        let signed_zero = Op::SetClipGain {
            clip_id: audio_clip,
            old_gain_db: -0.0,
            new_gain_db: -3.0,
        };
        match apply_rejected(&mut doc, &signed_zero, "SetClipGain(old -0.0 vs +0.0)") {
            Ok(ModelError::OpStateMismatch { .. }) => Ok(()),
            Ok(other) => Err(format!(
                "-0.0 与 +0.0 位不同, 必须报 OpStateMismatch, 实际 {other:?}"
            )),
            Err(reason) => Err(reason),
        }
    }

    /// `SetClipGain` 的**新值**：非有限拒绝（`clip.audio.gain_db`）；有限极值接受。
    fn probe_set_clip_gain_new() -> Result<(), String> {
        let (mut doc, audio_clip) = numeric_fixture_with_audio_gain();
        for value in NON_FINITE_F32 {
            let op = Op::SetClipGain {
                clip_id: audio_clip,
                old_gain_db: 0.0,
                new_gain_db: value,
            };
            match apply_rejected(&mut doc, &op, "SetClipGain(new 非有限)") {
                Ok(ModelError::NonFiniteValue {
                    field: "clip.audio.gain_db",
                    ..
                }) => {}
                Ok(other) => {
                    return Err(format!(
                        "非有限新增益必须报 NonFiniteValue(\"clip.audio.gain_db\"), 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for value in [-f32::MAX, f32::MAX, f32::MIN_POSITIVE, -0.0, -60.0, 12.0] {
            let (mut doc, audio_clip) = numeric_fixture_with_audio_gain();
            let op = Op::SetClipGain {
                clip_id: audio_clip,
                old_gain_db: 0.0,
                new_gain_db: value,
            };
            apply_accepted(&mut doc, &op, "SetClipGain(有限极值)")?;
        }
        Ok(())
    }

    /// `SetNoteExpression` 的**旧概率**：只做逐位比较（NaN 与 `-0.0` 都不可能等于
    /// 文档现值）。
    fn probe_set_note_expression_old() -> Result<(), String> {
        let (mut doc, track, clip, note) = numeric_fixture_with_note();
        for value in NON_FINITE_F32 {
            let op = Op::SetNoteExpression {
                track_id: track,
                clip_id: clip,
                note_id: note,
                old_probability: Some(value),
                old_ratchet: None,
                old_micro_timing_ticks: None,
                new_probability: Some(0.5),
                new_ratchet: None,
                new_micro_timing_ticks: None,
            };
            match apply_rejected(&mut doc, &op, "SetNoteExpression(old 非有限)") {
                Ok(ModelError::OpStateMismatch { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "非有限旧概率必须报 OpStateMismatch, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        // 数值相等但**位不同**：`-0.0` != `+0.0`（逐位，⛔ 不是 `==`）。
        let mut doc = {
            let (mut doc, _, _, _) = numeric_fixture_with_note();
            let set_zero = Op::SetNoteExpression {
                track_id: track,
                clip_id: clip,
                note_id: note,
                old_probability: None,
                old_ratchet: None,
                old_micro_timing_ticks: None,
                new_probability: Some(0.0),
                new_ratchet: None,
                new_micro_timing_ticks: None,
            };
            set_zero
                .apply(&mut doc)
                .map_err(|error| format!("写 +0.0 失败: {error}"))?;
            doc
        };
        let signed_zero = Op::SetNoteExpression {
            track_id: track,
            clip_id: clip,
            note_id: note,
            old_probability: Some(-0.0),
            old_ratchet: None,
            old_micro_timing_ticks: None,
            new_probability: Some(0.5),
            new_ratchet: None,
            new_micro_timing_ticks: None,
        };
        match apply_rejected(
            &mut doc,
            &signed_zero,
            "SetNoteExpression(old -0.0 vs +0.0)",
        ) {
            Ok(ModelError::OpStateMismatch { .. }) => Ok(()),
            Ok(other) => Err(format!(
                "-0.0 与 +0.0 位不同, 必须报 OpStateMismatch, 实际 {other:?}"
            )),
            Err(reason) => Err(reason),
        }
    }

    /// `SetNoteExpression` 的**新概率**：非有限与 `0.0..=1.0` 外都报
    /// `ProbabilityOutOfRange`（与 [`MidiNote::validate`] 同一条口径）；端点接受。
    fn probe_set_note_expression_new() -> Result<(), String> {
        let (mut doc, track, clip, note) = numeric_fixture_with_note();
        for value in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.001,
            1.001,
            f32::MIN,
            f32::MAX,
        ] {
            let op = Op::SetNoteExpression {
                track_id: track,
                clip_id: clip,
                note_id: note,
                old_probability: None,
                old_ratchet: None,
                old_micro_timing_ticks: None,
                new_probability: Some(value),
                new_ratchet: None,
                new_micro_timing_ticks: None,
            };
            match apply_rejected(&mut doc, &op, "SetNoteExpression(概率越界)") {
                Ok(ModelError::ProbabilityOutOfRange { .. }) => {}
                Ok(other) => {
                    return Err(format!(
                        "越界新概率必须报 ProbabilityOutOfRange, 实际 {other:?}"
                    ));
                }
                Err(reason) => return Err(reason),
            }
        }
        for value in [0.0, f32::MIN_POSITIVE, 0.5, 1.0] {
            let (mut doc, track, clip, note) = numeric_fixture_with_note();
            let op = Op::SetNoteExpression {
                track_id: track,
                clip_id: clip,
                note_id: note,
                old_probability: None,
                old_ratchet: None,
                old_micro_timing_ticks: None,
                new_probability: Some(value),
                new_ratchet: None,
                new_micro_timing_ticks: None,
            };
            apply_accepted(&mut doc, &op, "SetNoteExpression(概率端点)")?;
        }
        Ok(())
    }

    /// 扫描器的**正向对照**：写在一行里的载荷字段必须被看见。
    ///
    /// 为什么需要：`every_numeric_field_in_the_model_is_inventoried` 的全部判别力都来自
    /// `scan_numeric_fields` 的识别器。实测（改动前）：下面三种形态对识别器**完全不可见** ——
    /// 把任意一种加进 `src/**`，那条判据保持全绿，于是"新数值字段必被登记"这条常驻判据
    /// 可以被三种常见写法绕过。这条判据按合成输入逐个钉住识别器的牙口
    /// （与 `tests/model_isolation.rs` 里 `code_has` 的正向对照同一手法）。
    ///
    /// 期望值口径：每行返回的字段名按出现顺序、允许重复（外层与内层花括号都会被扫描，
    /// 因此 `numeric_field` 对同样的 `name: f32` 可能命中两次）；调用方
    /// `scan_numeric_fields` 负责排序与去重。
    #[test]
    fn the_numeric_field_scanner_sees_one_line_payloads_and_restricted_visibility() {
        // 一行多个载荷字段。
        assert_eq!(
            numeric_fields_on_line("One { gain_db: f32, pan: f32 },"),
            vec!["gain_db".to_owned(), "pan".to_owned()]
        );
        // 写在一行里的载荷（整个 `enum` 一行写完）。
        assert_eq!(
            numeric_fields_on_line("pub enum P { One { gain_db: f32 } }"),
            vec!["gain_db".to_owned()]
        );
        // 写在一行里的声明（`struct` 字段在声明行自己身上）。
        assert_eq!(
            numeric_fields_on_line("struct S { pub gain_db: f32 }"),
            vec!["gain_db".to_owned()]
        );
        // 受限可见性、`Option<f32>`、属性前缀三种写法都要看得见。
        assert_eq!(
            numeric_fields_on_line("    pub(super) gain_db: f32,"),
            vec!["gain_db".to_owned()]
        );
        assert_eq!(
            numeric_fields_on_line("    pub(crate) level: Option<f32>,"),
            vec!["level".to_owned()]
        );
        assert_eq!(
            numeric_fields_on_line("#[serde(default)] pub x: Option<f64>,"),
            vec!["x".to_owned()]
        );
        // 负向对照：非数值字段、注释、属性行不许被收进来（否则判据会变成"什么都收"的假绿）。
        assert!(numeric_fields_on_line("    pub name: String,").is_empty());
        assert!(numeric_fields_on_line("    pub n: u64,").is_empty());
        assert!(numeric_fields_on_line("    /// 示例 { gain: f32 }").is_empty());
        assert!(numeric_fields_on_line("    #[serde(default)]").is_empty());
        assert_eq!(
            numeric_fields_on_line("    pub gain_db: f32, // 备注 { x: f32 }"),
            vec!["gain_db".to_owned()]
        );
        // `public` 只是以 `pub` 开头，它不是可见性关键字。
        assert_eq!(
            numeric_fields_on_line("    public: f32,"),
            vec!["public".to_owned()]
        );
    }

    /// 识别器的**第四组**正/负对照：折行类型、无名载荷（元组结构体 / 元组变体）、
    /// `use … as` 形态的数值别名。
    ///
    /// 为什么需要：第三组收紧之后仍然留着三条常见绕道。实测（本次注入，四次全绿）：
    /// `pub probe_wrapped: Option<` 换行写 `f32,`；`struct ProbeTupleNumeric(f32, f64);`；
    /// 枚举元组变体 `Scalar(f32)`；`use core::primitive::f32 as ProbeF32;` 之后的
    /// `pub probe_alias: ProbeF32` —— 四种写法各能藏一个数值字段过常驻清单判据。
    /// 本判据按合成输入逐个钉住新的识别面（正对照必须收进来，负对照必须不收），
    /// 折行那一组的"攒行"由 `scan_numeric_fields` 的 `pending` 缓冲承担，
    /// 这里同时钉住"单行不完整时必须先不收"。
    #[test]
    fn the_numeric_field_scanner_sees_wrapped_tuple_and_use_alias_forms() {
        // 折行类型：未闭合的那一行单看必须什么都收不到（由 `scan_numeric_fields` 攒行）。
        assert!(numeric_fields_on_line("    pub probe_wrapped: Option<").is_empty());
        assert!(has_unclosed_brackets("Option<"));
        assert!(!has_unclosed_brackets("Option< f32, >,"));
        assert_eq!(
            numeric_fields_on_line("    pub probe_wrapped: Option< f32, >,"),
            vec!["probe_wrapped".to_owned()]
        );

        // 无名载荷：元组结构体与元组变体的字段没有名字，按位置编号。
        assert_eq!(
            numeric_fields_on_line("pub struct ProbeTupleNumeric(f32, f64);"),
            vec!["#0".to_owned(), "#1".to_owned()]
        );
        assert_eq!(
            numeric_fields_on_line("    Scalar(f32),"),
            vec!["#0".to_owned()]
        );
        assert!(numeric_fields_on_line("    Scalar(String),").is_empty());
        assert!(
            numeric_unnamed_payloads("(f32, f64)", &std::collections::BTreeSet::new()).len() == 2
        );

        // `use …::f32 as NAME;` 也是数值别名的来源。
        assert_eq!(
            use_alias("use core::primitive::f32 as ProbeF32;"),
            Some("ProbeF32".to_owned())
        );
        assert_eq!(use_alias("use std::collections::BTreeMap as Map;"), None);
        assert_eq!(use_alias("use serde_json::Value;"), None);
        let mut use_aliases = std::collections::BTreeSet::new();
        use_aliases.insert("ProbeF32".to_owned());
        assert_eq!(
            numeric_fields_on_line_with("    pub probe_alias: ProbeF32,", &use_aliases),
            vec!["probe_alias".to_owned()]
        );
    }

    /// 识别器的**第三组**正/负对照：容器类型里的数值标量 + 数值类型别名。
    ///
    /// 为什么需要：识别器原先只把类型原文与
    /// `"f32" | "f64" | "Option<f32>" | "Option<f64>"` **逐字**比较。实测（收紧前）：
    /// 往 `src/**` 里加 `pub probe_curve: Vec<f32>` 或
    /// `type ProbeAlias = f32;` + `pub gain: ProbeAlias` 时，
    /// 常驻判据 `every_numeric_field_in_the_model_is_inventoried` **保持全绿** ——
    /// 两种常见写法可以各藏一个数值字段过清单判据。本判据按合成输入逐个钉住新的识别面
    /// （正对照必须收进来，负对照必须不收）。
    #[test]
    fn the_numeric_field_scanner_sees_container_types_and_type_aliases() {
        // 正对照：容器里的数值标量按**标识符**判定，不要求逐字相等。
        assert_eq!(
            numeric_fields_on_line("    pub probe_curve: Vec<f32>,"),
            vec!["probe_curve".to_owned()]
        );
        assert_eq!(
            numeric_fields_on_line("    pub probe_curve: [f64; 4],"),
            vec!["probe_curve".to_owned()]
        );
        assert_eq!(
            numeric_fields_on_line("    pub probe_curve: Option<Vec<f32>>,"),
            vec!["probe_curve".to_owned()]
        );

        // 正对照：数值类型别名（`type X = f32;`）之后，类型写 `X` 的字段也是数值字段。
        let mut numeric_aliases = std::collections::BTreeSet::new();
        numeric_aliases.insert("ProbeAlias".to_owned());
        assert_eq!(
            numeric_fields_on_line_with("    pub gain: ProbeAlias,", &numeric_aliases),
            vec!["gain".to_owned()]
        );
        assert_eq!(
            numeric_fields_on_line_with("    pub gain: Option<Vec<ProbeAlias>>,", &numeric_aliases),
            vec!["gain".to_owned()]
        );
        // 别名本身要被识别出来（数值 / 非数值两种）。
        assert_eq!(
            type_alias("type ProbeAlias = f32;"),
            Some(("ProbeAlias".to_owned(), true))
        );
        assert_eq!(
            type_alias("pub type NameAlias = String;"),
            Some(("NameAlias".to_owned(), false))
        );
        assert_eq!(
            type_alias("type Err = ModelError;"),
            Some(("Err".to_owned(), false))
        );
        // 带泛型参数或没有 `=` 的声明不是别名。
        assert_eq!(type_alias("type Generic<T> = Vec<T>;"), None);
        assert_eq!(type_alias("typealias X;"), None);

        // 负对照：别名集合里没有的类型 / 非数值容器 / 非数值标量都不许被收进来。
        assert!(
            numeric_fields_on_line_with("    pub name: NameAlias,", &numeric_aliases).is_empty()
        );
        assert!(
            numeric_fields_on_line_with("    pub ids: Vec<EntityId>,", &numeric_aliases).is_empty()
        );
        assert!(numeric_fields_on_line_with("    pub n: u64,", &numeric_aliases).is_empty());
    }

    /// 识别器的第三条盲区：**字段名前缀与它的类型分处两行**。
    ///
    /// 实测：`pub gain_db:`（换行）`f32,` 这种写法对逐行识别器完全不可见 ⇒
    /// 一个数值字段可以用"类型换行"绕过 `every_numeric_field_in_the_model_is_inventoried`。
    /// `scan_numeric_fields` 用 `incomplete_field_prefix` 把两行拼起来再抽取；
    /// 这里按合成输入逐个钉住该前缀识别器（正/负对照）。
    #[test]
    fn the_numeric_field_scanner_sees_a_field_type_on_the_next_line() {
        assert_eq!(
            incomplete_field_prefix("    pub gain_db:"),
            Some("pub gain_db:".to_owned())
        );
        assert_eq!(
            incomplete_field_prefix("    pub(crate) gain_db:"),
            Some("pub(crate) gain_db:".to_owned())
        );
        // 拼接之后的整行必须被识别器看得见（这就是 `scan_numeric_fields` 做的事）。
        assert_eq!(
            numeric_fields_on_line(&format!(
                "{} f32,",
                incomplete_field_prefix("    pub gain_db:").expect("字段名前缀")
            )),
            vec!["gain_db".to_owned()]
        );
        assert_eq!(
            numeric_fields_on_line(&format!(
                "{} Option<f64>,",
                incomplete_field_prefix("    gain_db:").expect("字段名前缀")
            )),
            vec!["gain_db".to_owned()]
        );
        // 负对照：已经带类型的字段行、文档行、属性行都不是"未完成前缀"。
        assert!(incomplete_field_prefix("    pub gain_db: f32,").is_none());
        assert!(incomplete_field_prefix("    /// 文档").is_none());
        assert!(incomplete_field_prefix("    #[serde(default)]").is_none());
    }

    /// 类别 1／4 的**机械清单**：源码里每一个 `f32`／`f64` 字段都必须在冻结表里。
    ///
    /// 这条判据挡的是"新增了一个外部数值字段，但没人给它判据"—— 本仓库命中过的
    /// 7 类缺陷里第 1 类的入口。漏登记与多登记都会红。
    #[test]
    fn every_numeric_field_in_the_model_is_inventoried() {
        let found = scan_numeric_fields();
        let mut expected: Vec<String> = NUMERIC_FIELD_INVENTORY
            .iter()
            .map(|key| (*key).to_owned())
            .collect();
        expected.sort();

        // ⭐ **正向哨兵**（第 41 条的加强版）：断言抽取器**确实看得见**一组已知的、
        // 今天就在 `src/` 里的数值字段。
        //
        // ⚠ **它防的是"方向相反"那种失灵**：别名表目前只认 `type X = f32;` 与
        // **行首** `use …::f32 as X;` 两种形态（见 `type_alias` / `use_alias`）。
        // 实测（本次注入）：把某个已知字段的类型换成 `pub use … as ProbeF32;` 再导出
        // 的别名 ⇒ ⭐ **抽取器看不见它** ⇒ `found` 少一条 ⇒ **集合相等那条判据确实会红**，
        // ⚠ 但它报的是"**清单多了一条**"（`found` 少 ⇒ 站在 `expected` 的角度看是"多"）
        // ⇒ ⭐ **方向相反，会把人引向去删冻结清单、而正解是修抽取器**。
        //
        // ⇒ 本哨兵把"抽少"变成**指名道姓**的响亮失败：**先**说是抽取器的错，
        // 并且点名"这个字段今天确实存在、抽取器却看不见它"。
        // ⛔ 它**不是**集合相等的重复：集合相等判"两边一样"，本哨兵判
        // "抽取器对这几个字段有效"—— 前者红时给不出方向，后者红时直接指抽取器。
        // ⭐ ⭐ **别名形态夹具**（内存文本 ⇒ ⛔ 不污染冻结清单 `NUMERIC_FIELD_INVENTORY`）。
        //
        // ⚠ 防的是"抽取器**看得见**哪些 `use` 写法"这件事本身：别名表是抽取器最容易
        // 失明的一环，而失明的**后果是方向相反的红**（见下）。这里把四种可见性前缀
        // **逐条**断言，于是今后谁收紧/回退 `use_alias`，本夹具**当场**红并指明抽取器。
        //
        // 注入验证（第二轮，2026-10-14）：把 `use_alias` 里 `pub use ` 这个前缀**删掉**
        // （即回退到"只认行首 `use `"的旧形态）⇒ 本夹具必须红，且报"抽取器看不见"。
        for (label, source) in [
            ("行首 use", "use core::primitive::f32 as MyFloat;"),
            ("pub use", "pub use core::primitive::f32 as MyFloat;"),
            (
                "pub(crate) use",
                "pub(crate) use core::primitive::f32 as MyFloat;",
            ),
            (
                "pub(super) use",
                "pub(super) use core::primitive::f32 as MyFloat;",
            ),
            ("type 别名", "pub type MyFloat = f32;"),
        ] {
            let aliases = numeric_aliases_in(source);
            assert!(
                aliases.contains("MyFloat"),
                "⭐ 别名形态夹具失败（{label}）：抽取器**看不见**这一段声明\n                   `{source}`\n                   它应被识别为数值别名 `MyFloat`，实际抽到 {aliases:?}。\n                   ⚠ 这是**抽取规则**的盲区（`use_alias` 的可见性前缀表），\
                 ⛔ 不是冻结清单的问题。"
            );
        }

        for sentinel in [
            "src/project.rs::YebanProjectV1::bpm",
            "src/project.rs::TrackV3::volume_db",
            "src/project.rs::RoutingEdge::gain_db",
            "src/project.rs::SceneV3::tempo",
            "src/ops.rs::Op::SetParam.new_val",
        ] {
            assert!(
                found.iter().any(|entry| entry == sentinel),
                "⭐ 正向哨兵失败：抽取器**看不见**已知的数值字段 `{sentinel}`。\n\
                 它今天确实在 `src/` 里 ⇒ 这是**抽取规则**的盲区（例如字段类型用了\
                 `pub use … as X;` 再导出的别名 —— `use_alias` 只认**行首** `use `）。\n\
                 ⚠ 正解是**修抽取规则**，⛔ 不是删冻结清单 `NUMERIC_FIELD_INVENTORY`。\n\
                 本判据抽到的 {count} 条见下：\n{found:#?}",
                count = found.len()
            );
        }
        assert_eq!(
            found, expected,
            "源码里的数值字段与冻结清单（NUMERIC_FIELD_INVENTORY）不一致;\n\
             新增字段请登记并补判定, 删字段请同步清单"
        );
        // ⚠ **计数不写死**（负责人 2026-10-14 授权：纯计数类断言放开、功能优先）。
        // 它**紧跟在**上面那条 `assert_eq!(found, expected)` 的**集合相等**之后 ⇒ 数学上
        // 冗余，而每加一个数值字段都要改这个 29。只留**防空**（解析失灵响亮失败）。
        assert!(!found.is_empty(), "解析出 0 条数值字段声明 ⇒ 抽取规则失效");
    }

    /// 逐项判定：清单里每个**入口**字段都有一行判定，且该行的探针必须真的成立。
    ///
    /// `ModelError` 的 9 个 `value` 字段是错误输出载体（不是入口），
    /// 因此被**显式**豁免 —— 豁免集合本身也被钉住（恰好 9 条），不能悄悄扩大
    /// （第 8 条由逐件处理线期 2 显式改钉：`LaneChainPanOutOfRange.value`；
    /// 第 9 条由 P4 显式改钉：`LaneChainGainOutOfRange.value`）。
    #[test]
    fn every_numeric_entry_point_has_a_passing_policy_probe() {
        let inventory: std::collections::BTreeSet<&str> =
            NUMERIC_FIELD_INVENTORY.iter().copied().collect();
        let outputs: std::collections::BTreeSet<&str> = inventory
            .iter()
            .copied()
            .filter(|key| key.starts_with("src/error.rs::ModelError::"))
            .collect();
        assert_eq!(
            outputs.len(),
            12,
            "输出载体豁免必须恰好 12 条（ModelError 的 value 字段）: {outputs:?}"
        );
        let expected: std::collections::BTreeSet<&str> =
            inventory.difference(&outputs).copied().collect();
        let registered: std::collections::BTreeSet<&str> = NUMERIC_FIELD_POLICY
            .iter()
            .map(|(key, _, _)| *key)
            .collect();
        assert_eq!(
            registered, expected,
            "判定表与机械清单必须**双向**对齐（漏一行/多一行都红）"
        );

        for (key, verdict, probe) in NUMERIC_FIELD_POLICY {
            probe().unwrap_or_else(|reason| panic!("{key} 的判定「{verdict}」不成立: {reason}"));
        }
    }

    fn probe_clip_fade_coefficients() -> Result<(), String> {
        crate::clip_fade::normalization_numeric_policy_probe()
    }

    /// `#311a`：弯音曲线的形状规则必须**在入口上**生效，而不只是单测里。
    ///
    /// 三条腿（⭐ `#311b`：腿 ① 随 `ADR-0012` D4 的 2026-10-25 裁决换成"首点可以晚"）：
    /// - **写入路径** `Op::AddClip` ⇒ `[(240, 200)]`（首点不在 0）**必须写入成功**
    ///   ——D4 已改成"首点任意 `tick ≥ 0`、首点之前取 0"，模型⛔ 不再拒绝它；
    ///   真正的非法形状（倒序）仍在**同一个入口**被拒，且文档**逐字节不动**；
    /// - **读取路径的等价物** `YebanProjectV1::validate()`（加载器读完之后调的就是它）
    ///   ⇒ 绕开 `Op` 直接入池的非法曲线必须被报出来；
    /// - **正对照**：两条合规曲线（含首点晚于 0 的那条）⇒ 两个入口都通过。
    #[test]
    fn pitch_bend_curve_rules_reach_the_clip_entry_points() {
        fn note_with(curve: Vec<(u64, i16)>) -> MidiNote {
            MidiNote {
                pitch_bend_curve: curve,
                ..MidiNote::default()
            }
        }
        fn clip_with(curve: Vec<(u64, i16)>) -> ClipPoolEntry {
            let note = note_with(curve);
            ClipPoolEntry {
                id: fixture_id(912),
                name: "Midi".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::from([(note.id, note)]),
                },
            }
        }

        // ① 写入路径（D4 裁决后的形态）：首点不在 0 ⇒ **合法**，曲线原样入池。
        let (mut doc, _) = numeric_fixture();
        Op::AddClip {
            clip: clip_with(vec![(240, 200)]),
        }
        .apply(&mut doc)
        .expect("D4：首点 tick 240 的曲线必须可写入（首点之前由播放侧取 0）");
        doc.validate()
            .expect("D4：写入之后工程必须合法（validate 不查首点）");
        let stored = doc
            .clip_pool
            .values()
            .find_map(|entry| match &entry.content {
                ClipContent::Midi { notes } => notes.values().next().cloned(),
                ClipContent::Audio { .. } => None,
            })
            .expect("片段池里必须有那个音符");
        assert_eq!(
            stored.pitch_bend_curve,
            vec![(240, 200)],
            "D4：模型⛔ 不许替用户补 `(0, 0)`"
        );

        // ①b 写入路径仍在守真正的非法形状：倒序 ⇒ 拒绝，且文档不动。
        let (mut doc, _) = numeric_fixture();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let error = Op::AddClip {
            clip: clip_with(vec![(0, 0), (240, 10), (120, 20)]),
        }
        .apply(&mut doc)
        .expect_err("倒序曲线必须在写入入口被拒");
        assert!(
            matches!(
                error,
                ModelError::PitchBendTicksNotAscending {
                    previous: 240,
                    tick: 120
                }
            ),
            "实际 {error:?}"
        );
        assert_eq!(serde_json::to_vec(&doc).expect("序列化"), before);
        assert!(doc.clip_pool.is_empty(), "被拒之后片段池必须为空");

        // ② 读取路径等价物：绕开 `Op` 直接入池 ⇒ `validate()` 必须报出来。
        let (mut doc, _) = numeric_fixture();
        doc.clip_pool.insert(
            fixture_id(912),
            clip_with(vec![(0, 0), (240, 10), (120, 20)]),
        );
        let error = doc
            .validate()
            .expect_err("加载后 validate 必须拒绝倒序的曲线");
        assert!(
            matches!(
                error,
                ModelError::PitchBendTicksNotAscending {
                    previous: 240,
                    tick: 120
                }
            ),
            "实际 {error:?}"
        );

        // ③ 正对照：合规曲线 ⇒ 写入与 `validate` 都通过。
        for curve in [vec![(0, 0), (240, 200)], vec![(240, 200)]] {
            let (mut doc, _) = numeric_fixture();
            Op::AddClip {
                clip: clip_with(curve.clone()),
            }
            .apply(&mut doc)
            .expect("合规曲线必须可写入");
            doc.validate().expect("合规曲线的工程必须合法");
            assert_eq!(doc.clip_pool.len(), 1, "曲线 {curve:?}");
        }
    }

    /// 类别 1：`Op::AddClip` 与 `YebanProjectV1::insert_clip` 曾经**不校验载荷**。
    ///
    /// 缺陷形态（改动前实测）：`apply` 返回 `Ok(())`、片段入池，随后
    /// `YebanProjectV1::validate()` 才报 `NonFiniteValue`/`ProbabilityOutOfRange`
    /// —— 也就是说"先污染、后报错"，而两个入口的书写者都以为载荷被检查过。
    #[test]
    fn add_clip_and_insert_clip_reject_non_finite_content() {
        for gain in NON_FINITE_F32 {
            let audio = ClipPoolEntry {
                id: fixture_id(910),
                name: "Audio".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::of_bytes(b"probe"),
                    gain_db: gain,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            };

            // ① Op 入口
            let (mut doc, _) = numeric_fixture();
            let before = serde_json::to_vec(&doc).expect("序列化");
            let error = Op::AddClip {
                clip: audio.clone(),
            }
            .apply(&mut doc)
            .expect_err("非有限片段增益必须被拒");
            assert!(
                matches!(&error, ModelError::NonFiniteValue { field, .. } if *field == "clip.audio.gain_db"),
                "实际 {error:?}"
            );
            assert_eq!(
                serde_json::to_vec(&doc).expect("序列化"),
                before,
                "被拒之后文档必须逐字节不动"
            );
            assert!(doc.clip_pool.is_empty(), "被拒之后片段池必须为空");
            assert_eq!(doc.validate(), Ok(()));

            // ② 文档级入口
            let mut doc = YebanProjectV1::default();
            let error = doc.insert_clip(audio).expect_err("非有限片段增益必须被拒");
            assert!(
                matches!(&error, ModelError::NonFiniteValue { field, .. } if *field == "clip.audio.gain_db"),
                "实际 {error:?}"
            );
            assert!(doc.clip_pool.is_empty(), "被拒之后片段池必须为空");
            assert_eq!(doc.validate(), Ok(()));

            // ③ MIDI 片段的音符概率（同一入口的另一种载荷）
            let note = MidiNote {
                probability: Some(gain),
                ..MidiNote::default()
            };
            let midi = ClipPoolEntry {
                id: fixture_id(911),
                name: "Midi".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::from([(note.id, note)]),
                },
            };
            let (mut doc, _) = numeric_fixture();
            let before = serde_json::to_vec(&doc).expect("序列化");
            let error = Op::AddClip { clip: midi.clone() }
                .apply(&mut doc)
                .expect_err("非有限音符概率必须被拒");
            assert!(
                matches!(error, ModelError::ProbabilityOutOfRange { .. }),
                "实际 {error:?}"
            );
            assert_eq!(serde_json::to_vec(&doc).expect("序列化"), before);
            assert!(doc.clip_pool.is_empty());
            assert_eq!(doc.validate(), Ok(()));

            let mut doc = YebanProjectV1::default();
            assert!(doc.insert_clip(midi).is_err());
            assert!(doc.clip_pool.is_empty());
        }
    }

    /// 类别 1：`insert_track` 曾不校验载荷（同族的 `insert_note` 校验），
    /// 于是"先污染、后由 `validate()` 报错"。既有期望值（合法音轨可插入、
    /// 身份重复报 `DuplicateEntityId`）一个都没动。
    #[test]
    fn insert_track_rejects_non_finite_payloads() {
        for volume in NON_FINITE_F32 {
            let mut doc = YebanProjectV1::default();
            let track = TrackV3 {
                id: fixture_id(920),
                name: "T".to_owned(),
                volume_db: volume,
                ..TrackV3::default()
            };
            let error = doc.insert_track(track).expect_err("非有限音量必须被拒");
            assert!(
                matches!(&error, ModelError::NonFiniteValue { field, .. } if *field == "track.volume_db"),
                "实际 {error:?}"
            );
            assert!(doc.tracks.is_empty(), "被拒之后音轨集合必须为空");
        }
        for pan in [f32::NAN, 1.5] {
            let mut doc = YebanProjectV1::default();
            let track = TrackV3 {
                id: fixture_id(921),
                name: "T".to_owned(),
                pan,
                ..TrackV3::default()
            };
            assert!(doc.insert_track(track).is_err(), "声相 {pan} 必须被拒");
            assert!(doc.tracks.is_empty());
        }

        let mut doc = YebanProjectV1::default();
        let track = midi_track(fixture_id(922));
        doc.insert_track(track.clone()).expect("合法音轨必须能插入");
        assert_eq!(
            doc.insert_track(track),
            Err(ModelError::DuplicateEntityId {
                id: fixture_id(922)
            }),
            "身份重复仍必须报 DuplicateEntityId"
        );
    }

    /// 类别 1：**载荷类型间接含 `f32`** 的其余 `Op` 入口也必须拒绝非有限值。
    ///
    /// `SetParam`／`SetMacro`／`SetRoutingGain` 由 `NUMERIC_FIELD_POLICY` 的三行覆盖；
    /// 这里补齐 `AddTrack`（`TrackV3::volume_db`）、`SetAutomationPoint`／
    /// `SetAutomationLane`（`AutomationPoint::value`）与 `Batch`（整批原子回滚）。
    #[test]
    fn every_numeric_op_entry_point_rejects_non_finite_payloads() {
        for value in NON_FINITE_F32 {
            // AddTrack
            let (mut doc, _) = numeric_fixture();
            let track = TrackV3 {
                id: fixture_id(930),
                name: "New".to_owned(),
                volume_db: value,
                ..TrackV3::default()
            };
            let error = Op::AddTrack { track, index: None }
                .apply(&mut doc)
                .expect_err("AddTrack 非有限音量必须被拒");
            assert!(
                matches!(&error, ModelError::NonFiniteValue { field, .. } if *field == "track.volume_db"),
                "实际 {error:?}"
            );
            assert!(doc.tracks.len() == 1, "被拒之后不得新增音轨");
            assert_eq!(doc.validate(), Ok(()));

            // SetAutomationPoint
            let (mut doc, f) = numeric_fixture();
            let error = Op::SetAutomationPoint {
                target: AutomationTarget::TrackVolume { track_id: f.master },
                point_id: f.point,
                old_point: None,
                new_point: AutomationPoint {
                    id: f.point,
                    tick: 0,
                    value,
                    curve: CurveType::Linear,
                },
            }
            .apply(&mut doc)
            .expect_err("SetAutomationPoint 非有限点值必须被拒");
            assert!(
                matches!(&error, ModelError::NonFiniteValue { field, .. } if *field == "automation.point.value"),
                "实际 {error:?}"
            );
            assert_eq!(doc.validate(), Ok(()));

            // SetAutomationLane
            let (mut doc, f) = numeric_fixture();
            let target = AutomationTarget::TrackVolume { track_id: f.master };
            let error = Op::SetAutomationLane {
                target,
                old_lane: None,
                new_lane: AutomationLane {
                    target,
                    points: BTreeMap::from([(
                        f.point,
                        AutomationPoint {
                            id: f.point,
                            tick: 0,
                            value,
                            curve: CurveType::Linear,
                        },
                    )]),
                    read_enabled: true,
                    write_mode: crate::project::AutomationWriteMode::Off,
                    domain: None,
                },
            }
            .apply(&mut doc)
            .expect_err("SetAutomationLane 非有限点值必须被拒");
            assert!(
                matches!(&error, ModelError::NonFiniteValue { field, .. } if *field == "automation.point.value"),
                "实际 {error:?}"
            );
            assert!(doc.automation_lane(&target).is_none());
            assert_eq!(doc.validate(), Ok(()));
        }

        // Batch：子操作非法 ⇒ 整批不生效（原子性 + 非有限拒绝）。
        let (mut doc, f) = numeric_fixture();
        let before = serde_json::to_vec(&doc).expect("序列化");
        let batch = Op::Batch {
            ops: vec![Op::SetParam {
                target: AutomationTarget::TrackVolume { track_id: f.master },
                old_val: -6.0,
                new_val: f32::NAN,
            }],
            description: "非有限子操作".to_owned(),
        };
        assert!(batch.apply(&mut doc).is_err(), "Batch 内的非有限写必须被拒");
        assert_eq!(
            serde_json::to_vec(&doc).expect("序列化"),
            before,
            "Batch 失败必须整批回滚"
        );
        assert_eq!(doc.validate(), Ok(()));
    }

    /// `DeviceDefinition::default()` 的载荷逐字段钉住。
    ///
    /// 为什么需要（第七轮注入实测）：把 `name: "Device"` 改成 `"Device "`（尾随空格）时
    /// 全仓判据保持全绿 —— 本 impl 的取值此前没有任何判据看着。
    #[test]
    fn device_definition_default_is_frozen_field_by_field() {
        let device = DeviceDefinition::default();
        assert_eq!(device.id, EntityId::default());
        assert_eq!(device.name, "Device");
        assert_eq!(device.kind, DeviceKind::default());
        assert!(!device.bypassed);
        assert!(device.params.is_empty());
        assert_eq!(device.latency_samples, 0);
        assert!(device.plugin.is_none());
    }

    /// `TrackV3::default()` 的载荷逐字段钉住。
    ///
    /// 为什么需要（第七轮注入实测）：把 `name: "Track"` 改成 `"Track "` 时全仓判据保持
    /// 全绿 —— `filled_project()` 里的音轨都带**显式**名字，所以样本冻结判据看不到
    /// `Default` 的取值。
    #[test]
    fn track_v3_default_is_frozen_field_by_field() {
        let track = TrackV3::default();
        assert_eq!(track.id, EntityId::default());
        assert_eq!(track.name, "Track");
        assert_eq!(track.kind, TrackKind::default());
        assert_eq!(track.volume_db, 0.0);
        assert_eq!(track.pan, 0.0);
        assert!(!track.mute);
        assert!(!track.solo);
        assert!(!track.solo_safe);
        assert!(
            track.frozen.is_none(),
            "`frozen` 的默认值必须是 `None`（一等状态：未冻结；旧工程缺键读回即此值）"
        );
        assert!(track.folder_id.is_none());
        assert!(track.color.is_none());
        assert!(
            track.sampler.is_none(),
            "`sampler` 的默认值必须是 `None`（一等状态：这条轨不用采样器）"
        );
        assert!(track.devices.is_empty());
        assert!(track.macros.is_empty());
        assert!(track.automation_lanes.is_empty());
        assert!(track.clips.is_empty());
    }

    /// 采样器绑定（任务单 `#76`）：**默认不落盘**、带值时**逐字节往返**、路径**原样**保留。
    ///
    /// 为什么需要这一条：`sampler` 是"模型能表达 ＋ 能序列化 ＋ ⛔ 不改变旧工程"的
    /// **最小入口**。三件事必须各有判据，否则任一条都会被静默破坏：
    ///
    /// 1. **默认不变**：`None` ⇒ 键**消失**（不是 `null`）⇒ 既有夹具的字节不动。
    ///    这里显式把 `filled_project()` 的 lead 轨设回 `None` 再比**整份工程**的
    ///    字节 —— 那正是"不带 SFZ 的工程输出与改动前逐位相同"。
    /// 2. **往返稳定**：带绑定的工程 `to_string` → `from_str` → `to_string` 逐字节相同。
    /// 3. **路径是留痕字符串**：模型⛔ 不校验、⛔ 不规范化（空串 / 反斜杠 / 前后空格
    ///    一律原样收下）—— 与 [`AssetMetadata::original_path`] 同一口径。
    #[test]
    fn sampler_binding_is_absent_by_default_and_round_trips_verbatim() {
        // ---- ① 默认：键**消失**（`skip_serializing_if`），不是写成 `null` ----
        let default_track = serde_json::to_value(TrackV3::default()).expect("序列化默认音轨");
        assert!(
            default_track.get("sampler").is_none(),
            "默认音轨不得写出 `sampler` 键（`None` ⇒ `skip_serializing_if`）: {default_track}"
        );

        // ---- ② 把字段显式设回 `None` ⇒ 整份夹具工程逐字节不变 ----
        let lead = fixture_id(2);
        let mut without = filled_project();
        without
            .track_mut(&lead)
            .expect("夹具的 lead 轨必须在")
            .sampler = None;
        assert_eq!(
            serde_json::to_string(&without).expect("序列化"),
            serde_json::to_string(&filled_project()).expect("序列化"),
            "`sampler = None` 不得移动既有夹具工程的任何一个字节"
        );

        // ---- ③ 带值：往返逐字节稳定 ＋ 路径原样（含空串 / 反斜杠 / 空格）----
        for path in ["instruments/lead.sfz", "", r"C:\sfz\a b.sfz", "  spaced  "] {
            let mut project = filled_project();
            project.track_mut(&lead).expect("lead 在").sampler = Some(SamplerBinding {
                note_octave_override: None,
                path: path.to_owned(),
            });
            assert_eq!(
                project.validate(),
                Ok(()),
                "模型⛔ 不发明路径校验 ⇒ `{path}` 不得被拒"
            );
            assert_eq!(project.check_readable(), Ok(()));
            let first = serde_json::to_string_pretty(&project).expect("序列化");
            let back: YebanProjectV1 = serde_json::from_str(&first).expect("读回");
            assert_eq!(back, project, "路径 `{path}` 往返后必须逐字段相等");
            assert_eq!(
                serde_json::to_string_pretty(&back).expect("再序列化"),
                first,
                "路径 `{path}` 往返必须**逐字节**相同"
            );
            assert_eq!(
                back.track(&lead).expect("lead 在").sampler,
                Some(SamplerBinding {
                    note_octave_override: None,
                    path: path.to_owned()
                }),
                "路径必须**原样**保留（⛔ 不规范化、⛔ 不解析）"
            );
        }

        // ---- ④ 落盘形态：`"sampler":{"path":"…"}`（对象、值只是字符串）----
        let mut project = filled_project();
        project.track_mut(&lead).expect("lead 在").sampler = Some(SamplerBinding {
            note_octave_override: None,
            path: "instruments/lead.sfz".to_owned(),
        });
        let json = serde_json::to_string(&project).expect("序列化");
        assert!(
            json.contains(r#""sampler":{"path":"instruments/lead.sfz"}"#),
            "落盘形态必须是单键对象 `sampler.path`: {json}"
        );
    }

    /// 内嵌采样映射表：**默认不落盘**、带值时**逐字节往返**、键与值**原样**保留。
    ///
    /// 与 `sampler` 同一条 skip discipline：空表 ⇒ 键**消失**（不是 `{}`），
    /// 既有夹具工程的字节不动（只读打开旧工程、渲染旧工程逐位不变的模型面）。
    /// 值是 SHA-256 小写十六进制 —— 模型只收字符串，⛔ 不校验哈希形状
    /// （与 `SamplerBinding.path` 同一口径：留痕字符串，校验是控制侧的事）。
    #[test]
    fn embedded_samples_is_absent_by_default_and_round_trips_verbatim() {
        // ---- ① 默认：键**消失**，不是写成 `{}` ----
        let default_project =
            serde_json::to_value(YebanProjectV1::default()).expect("序列化默认工程");
        assert!(
            default_project.get("embedded_samples").is_none(),
            "默认工程不得写出 `embedded_samples` 键（空表 ⇒ `skip_serializing_if`）: {default_project}"
        );

        // ---- ② 空表显式写回 ⇒ 整份夹具工程逐字节不变 ----
        let mut without = filled_project();
        without.embedded_samples = BTreeMap::new();
        assert_eq!(
            serde_json::to_string(&without).expect("序列化"),
            serde_json::to_string(&filled_project()).expect("序列化"),
            "`embedded_samples` 为空不得移动既有夹具工程的任何一个字节"
        );

        // ---- ③ 带值：往返逐字节稳定 ＋ 键升序 ＋ 键/值原样 ----
        let mut project = filled_project();
        project
            .embedded_samples
            .insert("assets/samples/kit/001.sfz".to_owned(), "a".repeat(64));
        project
            .embedded_samples
            .insert("assets/samples/kit/snare.wav".to_owned(), "b".repeat(64));
        assert_eq!(project.validate(), Ok(()), "映射表不得被模型校验拒绝");
        assert_eq!(project.check_readable(), Ok(()));
        let first = serde_json::to_string_pretty(&project).expect("序列化");
        let back: YebanProjectV1 = serde_json::from_str(&first).expect("读回");
        assert_eq!(back, project, "映射表往返后必须逐字段相等");
        assert_eq!(
            serde_json::to_string_pretty(&back).expect("再序列化"),
            first,
            "映射表往返必须**逐字节**相同"
        );
        // BTreeMap ⇒ 落盘键升序：`.sfz` 在 `.wav` 之前（`001.sfz` < `snare.wav`）。
        let sfz_at = first
            .find("\"assets/samples/kit/001.sfz\"")
            .expect("sfz 键在");
        let wav_at = first
            .find("\"assets/samples/kit/snare.wav\"")
            .expect("wav 键在");
        assert!(sfz_at < wav_at, "映射表落盘必须按键升序: {first}");
        // 缺键读回 ⇒ 空表（旧工程无此键，`#[serde(default)]` 顶上）。
        let old: YebanProjectV1 =
            serde_json::from_str(&serde_json::to_string(&filled_project()).expect("序列化"))
                .expect("旧工程读回");
        assert!(
            old.embedded_samples.is_empty(),
            "无 `embedded_samples` 键的旧工程读回必须是空表"
        );
    }

    /// `RoutingGraph::validate` 的**四类结构检查逐条点名校验**（含正对照）。
    ///
    /// 为什么需要（第八轮 · R58 权威转移）：`yeban-render` 把 `graph.validate()` 当
    /// **权威**并透传（`crates/yeban-render/src/render.rs:477` ⇒ `RenderError::InvalidGraph`）。
    /// 既有判据只钉了 4 类里的 2 类（重复节点、悬挂端点）⇒ 另两类的**拒绝原因**没有任何
    /// 判据：边键与内嵌 `id` 不一致（`EntityKeyMismatch`）、增益非有限（`NonFiniteValue`）。
    /// 判定松了，`render` 只会如实转发一个错判定。
    #[test]
    fn routing_graph_validate_rejects_each_structural_class_by_name() {
        let node_a = fixture_id(1);
        let node_b = fixture_id(2);
        let edge_id = fixture_id(10);
        let ghost = fixture_id(99);
        let edge = |id: EntityId,
                    source_node: EntityId,
                    destination_node: EntityId,
                    gain_db: Option<f32>| RoutingEdge {
            id,
            source_node,
            destination_node,
            kind: RoutingKind::BusToMaster,
            gain_db,
            source_lane: None,
            dest_lane: None,
        };

        // ---- 正对照：一张自洽的图必须通过（否则下面的"拒绝"会退化成"什么都拒绝"）----
        let valid = RoutingGraph {
            nodes: vec![node_a, node_b],
            edges: BTreeMap::from([(edge_id, edge(edge_id, node_a, node_b, Some(-3.0)))]),
        };
        assert_eq!(valid.validate(), Ok(()));

        // ---- 1. 节点列表重复 ----
        let duplicate_nodes = RoutingGraph {
            nodes: vec![node_a, node_a],
            edges: BTreeMap::new(),
        };
        assert_eq!(
            duplicate_nodes.validate(),
            Err(ModelError::DuplicateEntityId { id: node_a })
        );

        // ---- 2. 边的键与内嵌 `id` 不一致 ----
        let foreign_key = fixture_id(11);
        let key_mismatch = RoutingGraph {
            nodes: vec![node_a, node_b],
            edges: BTreeMap::from([(foreign_key, edge(edge_id, node_a, node_b, None))]),
        };
        assert_eq!(
            key_mismatch.validate(),
            Err(ModelError::EntityKeyMismatch {
                key: foreign_key,
                embedded: edge_id,
            })
        );

        // ---- 3. 端点不在 `nodes` 里（源侧、目的侧各一格）----
        let dangling_source = RoutingGraph {
            nodes: vec![node_a],
            edges: BTreeMap::from([(edge_id, edge(edge_id, ghost, node_a, None))]),
        };
        assert_eq!(
            dangling_source.validate(),
            Err(ModelError::RoutingNodeNotFound { id: ghost })
        );
        let dangling_destination = RoutingGraph {
            nodes: vec![node_a],
            edges: BTreeMap::from([(edge_id, edge(edge_id, node_a, ghost, None))]),
        };
        assert_eq!(
            dangling_destination.validate(),
            Err(ModelError::RoutingNodeNotFound { id: ghost })
        );

        // ---- 4. 增益非有限（由 `RoutingEdge::validate` 承担）----
        // 用 `INFINITY` 而不是 `NAN`：判据自己靠 `==` 比较 `f64` 载荷，而 `NaN != NaN`。
        let non_finite = RoutingGraph {
            nodes: vec![node_a, node_b],
            edges: BTreeMap::from([(edge_id, edge(edge_id, node_a, node_b, Some(f32::INFINITY)))]),
        };
        assert_eq!(
            non_finite.validate(),
            Err(ModelError::NonFiniteValue {
                field: "routing.edge.gain_db",
                value: f64::INFINITY,
            })
        );

        // ---- R58：同一个 `==` 上必须有一条 `assert_ne!` ----
        // `ModelError` / `Result` 的 `PartialEq` 若被削弱成"恒等"，上面全部 `assert_eq!`
        // 会一起变成空判据而**没有一条变红**；下面这几条就是那个失效模式的探测器。
        assert_ne!(valid.validate(), duplicate_nodes.validate());
        assert_ne!(valid.validate(), key_mismatch.validate());
        assert_ne!(duplicate_nodes.validate(), key_mismatch.validate());
        assert_ne!(
            duplicate_nodes.validate(),
            Err(ModelError::DuplicateEntityId { id: node_b }),
            "不同的重复身份必须给出不同的错误值"
        );
    }

    /// `RoutingGraph::validate` 的**权威边界**：结构自洽 + 音频无环；其余拓扑沉默。
    ///
    /// T-FIX-52 起音频子图成环由模型层**响亮拒绝**（自环与二元环都在这里钉住）。
    /// 平行边、悬挂节点、全局可达性仍不在本判定里：主总线可达性是
    /// `YebanProjectV1` 的跨集合条件，渲染侧另有 Kahn 排序。
    #[test]
    fn routing_graph_validate_only_checks_structure_and_audio_acyclicity() {
        let node_a = fixture_id(1);
        let node_b = fixture_id(2);
        let edge_id = fixture_id(10);
        let edge = |id: EntityId, source_node: EntityId, destination_node: EntityId| RoutingEdge {
            id,
            source_node,
            destination_node,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        };

        // 1) 自环：T-FIX-52 起是**音频环** ⇒ 拒绝并给闭合路径。
        let self_loop = RoutingGraph {
            nodes: vec![node_a],
            edges: BTreeMap::from([(edge_id, edge(edge_id, node_a, node_a))]),
        };
        assert_eq!(
            self_loop.validate(),
            Err(ModelError::RoutingCycle {
                path: vec![node_a, node_a]
            }),
            "自环必须响亮拒绝"
        );

        // 2) 二元环 a→b→a：同样拒绝。
        let cycle = RoutingGraph {
            nodes: vec![node_a, node_b],
            edges: BTreeMap::from([
                (edge_id, edge(edge_id, node_a, node_b)),
                (fixture_id(11), edge(fixture_id(11), node_b, node_a)),
            ]),
        };
        assert_eq!(
            cycle.validate(),
            Err(ModelError::RoutingCycle {
                path: vec![node_a, node_b, node_a]
            }),
            "二元环必须响亮拒绝"
        );

        // 3) 平行边（同一对端点两条边）：结构上自洽 ⇒ 通过。
        let parallel = RoutingGraph {
            nodes: vec![node_a, node_b],
            edges: BTreeMap::from([
                (edge_id, edge(edge_id, node_a, node_b)),
                (fixture_id(11), edge(fixture_id(11), node_a, node_b)),
            ]),
        };
        assert_eq!(parallel.validate(), Ok(()), "平行边不是结构错误");

        // 4) 悬挂节点（没有任何边引用它）⇒ 通过（`render` 自己剪掉）。
        let hanging = RoutingGraph {
            nodes: vec![node_a, node_b, fixture_id(3)],
            edges: BTreeMap::from([(edge_id, edge(edge_id, node_a, node_b))]),
        };
        assert_eq!(hanging.validate(), Ok(()), "悬挂节点不是结构错误");

        // 5) 图里根本没有"主总线"这个概念：`RoutingGraph` 不知道谁是 master ⇒ 通过。
        let without_master = RoutingGraph {
            nodes: vec![node_a, node_b],
            edges: BTreeMap::new(),
        };
        assert_eq!(
            without_master.validate(),
            Ok(()),
            "主总线是**跨集合**条件（`YebanProjectV1` 才看得到），不在本判定里"
        );
        // R125：本判据**故意**用"空边集 / 无 master"这类**待测输入**（空输入安全），
        // 与"域意外为空 ⇒ 判据真空"是两回事——机械规则区分不了，所以这里显式断言
        // **夹具清单**非空且达到类别下界（⛔ 不是断言某个集合非空）。
        let fixtures: [(&str, &RoutingGraph); 5] = [
            ("自环", &self_loop),
            ("环", &cycle),
            ("平行边", &parallel),
            ("悬挂节点", &hanging),
            ("无 master", &without_master),
        ];
        assert_eq!(
            fixtures.len(),
            5,
            "R125：拓扑夹具清单必须覆盖 5 类（清单本身不得为空）"
        );

        // R58：边界断言也要有 `assert_ne!` 落在**同一个** `==` 上。
        // ⚠️ 探针必须是"**同一** `ModelError` 变体、**不同**载荷"：`Ok(())` vs `Err(_)`
        // 由 `Result` 的判别式就判完了，`ModelError::PartialEq` 被削弱时它照样通过。
        assert_ne!(
            Err::<(), ModelError>(ModelError::RoutingNodeNotFound { id: node_a }),
            Err::<(), ModelError>(ModelError::RoutingNodeNotFound { id: node_b }),
            "同一变体、不同载荷必须判为不同（R58：这一条才是 ModelError::PartialEq 的探针）"
        );
        assert_eq!(
            Err::<(), ModelError>(ModelError::RoutingNodeNotFound { id: node_a }),
            Err::<(), ModelError>(ModelError::RoutingNodeNotFound { id: node_a }),
            "载荷相同必须判为相同（与上一条成对）"
        );
    }

    /// **R94 掩码器**：把 Rust 源码里的**注释与字符串/字符字面量**换成空格，
    /// 但**保留换行**（行号与行结构不变）。识别器必须先掩码再找锚点。
    ///
    /// 为什么需要（第十轮）：本判据族按**文本锚点**切片（`find("pub struct RoutingGraph {")` /
    /// `find("\n    }\n")`）。锚点若出现在**注释或字符串**里，未掩码的扫描器会把它当真锚点
    /// ⇒ 判据被"假锚点"骗过（R94 的掩码缺失形态）。
    ///
    /// 为什么字符字面量只认闭合形态 `'x'` / `'\n'`：Rust 的**生命周期** `'de` / `'a` 也以 `'`
    /// 开头，把它们当字面量会吞掉大段代码（本文件就有 `impl<'de> Deserialize<'de>`）。
    fn mask_rust_comments_and_strings(text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut i = 0_usize;
        while i < chars.len() {
            let c = chars[i];
            if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
                while i < chars.len() && chars[i] != '\n' {
                    out.push(' ');
                    i += 1;
                }
                continue;
            }
            if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
                let mut depth = 0_usize;
                while i < chars.len() {
                    if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
                        depth += 1;
                        out.push(' ');
                        out.push(' ');
                        i += 2;
                        continue;
                    }
                    if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                        depth -= 1;
                        out.push(' ');
                        out.push(' ');
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    out.push(if chars[i] == '\n' { '\n' } else { ' ' });
                    i += 1;
                }
                continue;
            }
            if c == '"' {
                out.push(' ');
                i += 1;
                while i < chars.len() {
                    let d = chars[i];
                    if d == '\\' {
                        out.push(' ');
                        i += 1;
                        if i < chars.len() {
                            out.push(if chars[i] == '\n' { '\n' } else { ' ' });
                            i += 1;
                        }
                        continue;
                    }
                    if d == '"' {
                        out.push(' ');
                        i += 1;
                        break;
                    }
                    out.push(if d == '\n' { '\n' } else { ' ' });
                    i += 1;
                }
                continue;
            }
            if c == '\'' {
                let escaped = i + 3 < chars.len() && chars[i + 1] == '\\' && chars[i + 3] == '\'';
                let plain = i + 2 < chars.len() && chars[i + 2] == '\'';
                if escaped || plain {
                    let take = if escaped { 4 } else { 3 };
                    for _ in 0..take {
                        out.push(' ');
                        i += 1;
                    }
                    continue;
                }
            }
            out.push(c);
            i += 1;
        }
        out
    }

    /// 从 `project.rs` 的源码文本里抽出 `pub struct RoutingGraph { … }` 的字段名。
    ///
    /// R51 探针注释：**入口先规范化换行**（`\r\n` 与孤立 `\r` 都折成 `\n`）。
    /// 为什么：CI 的 windows 腿检出的是 **CRLF**，而本函数按**文本锚点**切片
    /// （`find("\n}")`）—— 不规范化时 Windows 上找不到锚点而 panic。
    /// 第八轮实测：`windows (yeban-mcp / yeban-model 的平台分支)` 只红这一条判据
    /// （`option::expect_failed`，`project.rs:5172`）。契约由
    /// `routing_graph_source_scan_pins_both_line_ending_contracts` 逐条钉住。
    fn routing_graph_fields_in_source(text: &str) -> Vec<String> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = mask_rust_comments_and_strings(&text);
        let struct_at = text.find("pub struct RoutingGraph {").expect("结构体定义");
        let struct_body = &text[struct_at..];
        let struct_end = struct_body.find("\n}").expect("结构体结束");
        struct_body[..struct_end]
            .lines()
            .filter_map(|line| {
                let rest = line.trim().strip_prefix("pub ")?;
                let (name, _) = rest.split_once(':')?;
                Some(name.trim().to_owned())
            })
            .collect()
    }

    /// 从 `project.rs` 的源码文本里抽出 `impl RoutingGraph` 里 `validate` 的正文。
    ///
    /// R51 探针注释：与上一条同因 —— **入口先规范化换行**，否则 `find("\n    }\n")`
    /// 在 CRLF 工作区上 panic。`RoutingGraph` 在文件里只有一个 `impl` 块，故锚点唯一。
    fn routing_graph_validate_body_in_source(text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = mask_rust_comments_and_strings(&text);
        let impl_at = text.find("impl RoutingGraph {").expect("impl 定义");
        let impl_body = &text[impl_at..];
        let fn_at = impl_body
            .find("pub fn validate(&self) -> Result<(), ModelError> {")
            .expect("validate 定义");
        let fn_body = &impl_body[fn_at..];
        let fn_end = fn_body.find("\n    }\n").expect("validate 结束");
        fn_body[..fn_end].to_owned()
    }

    /// **R60 的两条契约**：换行是 LF 还是 CRLF，识别器必须给出**同一个**答案。
    ///
    /// 为什么需要（第八轮事故）：只把 `find("\n…")` 改成"先规范化"是不够的 ——
    /// 那样只是修好了**本机**跑得到的那一侧，Windows 侧的行为仍然只能靠 CI 才发现。
    /// 本判据在**同一台机器上**同时喂 LF 与 CRLF 两种文本，逐条断言同一结果
    /// ⇒ 两条契约都被钉住（⛔ 不是 `cfg` 掉某一侧）。
    #[test]
    fn routing_graph_source_scan_pins_both_line_ending_contracts() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/project.rs"),
        )
        .expect("读取 project.rs");
        let lf = raw.replace("\r\n", "\n").replace('\r', "\n");
        let crlf = lf.replace('\n', "\r\n");
        assert_ne!(lf, crlf, "两种换行形态必须真的不同，否则本判据是空转的");

        for (name, text) in [("LF", &lf), ("CRLF", &crlf)] {
            assert_eq!(
                routing_graph_fields_in_source(text),
                vec!["nodes".to_owned(), "edges".to_owned()],
                "{name}: 字段抽取必须与换行形态无关"
            );
            let body = routing_graph_validate_body_in_source(text);
            assert!(
                body.contains("self.nodes"),
                "{name}: 正文抽取必须与换行无关"
            );
            assert!(
                body.contains("self.edges"),
                "{name}: 正文抽取必须与换行无关"
            );
            assert!(!body.contains("_ =>"), "{name}: 不得出现通配兜底");
        }
        // R58：同一个 `==` 上补 `assert_ne!`。
        assert_ne!(
            routing_graph_fields_in_source(&lf),
            vec!["edges".to_owned(), "nodes".to_owned()],
            "字段顺序也有意义"
        );
    }

    /// **机械守卫**：`RoutingGraph::validate` 必须**消费**结构体的每一个字段，且不得有通配兜底。
    ///
    /// 为什么需要（第八轮 · R58 的 fail-open 形态）：`validate` 的文档声明了 4 类检查，
    /// 但"声明"不是"覆盖"。一旦给 `RoutingGraph` 加一个字段而忘了在 `validate` 里查它，
    /// 那个字段就**默认通过**（`decode` 的 `Reconciliation` 就是这样 fail-open 的），
    /// 而 `render` 会继续把 `Ok` 当权威。本判据按**源码文本**逐字段点名，并禁止 `_ =>`。
    #[test]
    fn routing_graph_validate_covers_every_field_and_has_no_wildcard_fallback() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/project.rs"),
        )
        .expect("读取 project.rs");
        // 换行规范化在**识别器里**（见两个 helper 的文档）；这里只负责读字节。
        let text = raw.replace("\r\n", "\n").replace('\r', "\n");

        let fields = routing_graph_fields_in_source(&text);
        assert_eq!(
            fields,
            vec!["nodes".to_owned(), "edges".to_owned()],
            "字段集合变了 ⇒ 本判据与 validate 都必须跟着改（R58：不得留下默认通过的字段）"
        );
        let body = routing_graph_validate_body_in_source(&text);

        for field in &fields {
            assert!(
                body.contains(&format!("self.{field}")),
                "validate 必须**消费** `self.{field}` —— R58：权威判定不得有默认通过的字段"
            );
        }
        assert!(
            !body.contains("_ =>"),
            "validate 不得有通配兜底（fail-open 形态：新变体/新字段默认通过）"
        );
    }

    /// **R58 单字段差异探针**：`RoutingGraph` 与 `ClipPlacement` 的 `==` 必须逐字段有牙。
    ///
    /// 为什么需要（第九轮 · R69 三形状）：本 crate 有**成批**依赖
    /// `assert_eq!(back, graph)` / `assert_eq!(doc, before)` 的往返判据，
    /// 靠的是 `derive PartialEq`。一旦某个字段的 `PartialEq` 被削弱成"该字段恒等"，
    /// 那批判据会**同时变成空判据而无一变红**（第八轮 R58 对照实验已在 `Op` 上实测到）。
    /// 本判据对每个字段各给一条"**只差这一个字段**"的 `assert_ne!`（形状③），并配正侧
    /// `assert_eq!`；⛔ 不是"不同变体"那种假探针。
    #[test]
    fn routing_graph_and_clip_placement_equality_separate_every_field() {
        let node_a = fixture_id(1);
        let node_b = fixture_id(2);
        let edge_id = fixture_id(10);
        let edge = RoutingEdge {
            id: edge_id,
            source_node: node_a,
            destination_node: node_b,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        };
        let base = RoutingGraph {
            nodes: vec![node_a, node_b],
            edges: BTreeMap::from([(edge_id, edge)]),
        };
        assert_eq!(base, base.clone(), "同一值必须与自己相等（正侧）");
        assert_ne!(
            base,
            RoutingGraph {
                nodes: vec![node_a],
                ..base.clone()
            },
            "只差 `nodes` 必须判为不同"
        );
        assert_ne!(
            base,
            RoutingGraph {
                edges: BTreeMap::new(),
                ..base.clone()
            },
            "只差 `edges` 必须判为不同"
        );

        let placement = ClipPlacement::default();
        assert_eq!(
            placement,
            ClipPlacement::default(),
            "同值必须相等（正侧；`ClipPlacement` 是 `Copy`, 不写 `.clone()`）"
        );
        assert_ne!(
            placement,
            ClipPlacement {
                id: fixture_id(1),
                ..placement
            },
            "只差 `id` 必须判为不同"
        );
        assert_ne!(
            placement,
            ClipPlacement {
                clip_id: fixture_id(1),
                ..placement
            },
            "只差 `clip_id` 必须判为不同"
        );
        assert_ne!(
            placement,
            ClipPlacement {
                start_tick: 1,
                ..placement
            },
            "只差 `start_tick` 必须判为不同"
        );
        assert_ne!(
            placement,
            ClipPlacement {
                duration_ticks: 1,
                ..placement
            },
            "只差 `duration_ticks` 必须判为不同"
        );
        assert_ne!(
            placement,
            ClipPlacement {
                muted: true,
                ..placement
            },
            "只差 `muted` 必须判为不同"
        );
        assert_ne!(
            placement,
            ClipPlacement {
                loop_config: LoopConfig {
                    enabled: true,
                    ..placement.loop_config
                },
                ..placement
            },
            "只差 `loop_config.enabled` 必须判为不同"
        );
    }

    /// **R94 的探针**：掩码器必须先掩掉注释与字符串里的锚点，且**保留换行**；
    /// 并且要证明**识别器真的调用了掩码器**。
    ///
    /// 为什么需要：本判据族按文本锚点切片，未掩码时"注释/字符串里写一行
    /// `pub struct RoutingGraph {` 紧跟一行 `}`"就能把扫描器骗到别处（R94 的掩码缺失形态）。
    /// 本判据给掩码器喂一条**已知红**（假锚点必须被掩掉 ⇒ 识别器仍只认真定义）与一条
    /// **已知绿**（真代码不得被掩、换行数不变、真源码里的真锚点仍可被找到）。
    #[test]
    fn the_source_masker_hides_comments_and_strings_but_keeps_code_and_newlines() {
        // 块注释**跨行**且内含 `}`：未掩码时 `find("\n}")` 会在注释里就停下 ⇒ 抽到空字段。
        let fake = "/* pub struct RoutingGraph {\n} */\nfn real() {}\n";
        let masked = mask_rust_comments_and_strings(fake);
        assert!(
            !masked.contains("pub struct RoutingGraph {"),
            "注释里的锚点必须先被掩掉: {masked:?}"
        );
        assert!(masked.contains("fn real()"), "真代码不得被掩掉");
        assert_eq!(
            masked.matches('\n').count(),
            fake.matches('\n').count(),
            "掩码必须保留换行（行号不能漂）"
        );
        assert_eq!(masked.len(), fake.len(), "ASCII 输入下掩码必须保长");
        // 生命周期 `'de` 不得被当成字符字面量而吞掉后面的代码（本文件真有 `impl<'de>`）。
        let lifetimes = "impl<'de> Deserialize<'de> for X { fn f() {} }";
        assert_eq!(
            mask_rust_comments_and_strings(lifetimes),
            "impl<'de> Deserialize<'de> for X { fn f() {} }",
            "生命周期不得被掩码吞掉"
        );

        // 已知绿：真源码里的**真**锚点在掩码后仍然找得到，且行数不变。
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/project.rs"),
        )
        .expect("读取 project.rs");
        let text = raw.replace("\r\n", "\n").replace('\r', "\n");
        let masked_real = mask_rust_comments_and_strings(&text);
        assert!(masked_real.contains("pub struct RoutingGraph {"));
        assert!(masked_real.contains("impl RoutingGraph {"));
        assert_eq!(
            masked_real.matches('\n').count(),
            text.matches('\n').count(),
            "真源码掩码后行数必须不变"
        );
        // R58：同一个 `==` 上成对。
        assert_ne!(
            masked_real, text,
            "真源码里有注释/字符串 ⇒ 掩码结果必须与原文本不同"
        );

        // ⭐ 关键：把"注释里的假锚点"插到真源码**之前**，识别器仍必须只认后面那个真定义。
        // 未掩码时会先在注释里撞上锚点、并在注释内的 `}` 处停下 ⇒ 抽到空字段 ⇒ 红。
        let decoy = format!("/* pub struct RoutingGraph {{\n}} */\n{text}");
        assert_eq!(
            routing_graph_fields_in_source(&decoy),
            vec!["nodes".to_owned(), "edges".to_owned()],
            "注释里的假锚点不得被识别器当真（R94：识别器必须先掩码）"
        );
        assert!(
            routing_graph_validate_body_in_source(&decoy).contains("self.nodes"),
            "正文抽取也不得被注释里的假锚点带偏"
        );
    }

    /// **引用完整性审计**（`[MODEL-AST-004]` / `[ARCH-OPS-001]` 的通则）：
    /// 逐类破坏一处引用 ⇒ 断言结果**等于**登记的**分类**。
    ///
    /// 指标（对象 + 单位）：**引用种类**（单位 = 类）。每一类做**一次**破坏，
    /// 记录 `validate()` 是否拒绝，并与该类的**登记**比对 —— ⛔ 三类都可能：
    ///
    /// * `RejectedByValidate` —— 这一类的存在性由 `validate()` 强制；
    /// * `ExistenceCheckedElsewhere` —— ⭐ **有意不进 `validate()`**：这一类的
    ///   悬空是一份文档在**合法操作之后**的正常中间态，因此存在性由唯一**求值入口**
    ///   （[`AutomationTarget::validate_against`]）负责。判据**同时**断言
    ///   `validate()` 接受它**且** `validate_against` 拒绝它 ⇒ "有意"这句话是被证过的，
    ///   ⛔ 不是口头声明。
    ///
    /// ⚠ **空跑防线**：每一类的变异都断言"真的改到了东西"—— 实测抓到过一次：
    /// 夹具里**第一条音轨没有摆放**，于是 `placement→clip_pool` 那一行原先根本没改到，
    /// 读数是一个**空转的 false**。修成"逐轨找第一个摆放"之后真读数才是 `true`。
    ///
    /// ⚠ ⭐ **一处比"有意"更强的证据**（本轮实测）：想在 `TrackV3::validate` 里做这条
    /// 存在性检查是**结构上做不到的** —— 它的签名是 `fn validate(&self)`，
    /// **拿不到工程文档**，因此 `target.validate_against(doc)` 在那里根本没有 `doc` 可传
    /// （我按"注入"试过：`error[E0423]: cannot find value 'doc' in this scope`）。
    /// 存在性检查**必须**落在拿得到文档的那一层（[`AutomationTarget::validate_against`]）。
    /// ⚠ 如实登记：那次注入是**编译红、⛔ 不是行为红**，因此它**不**算本判据的牙
    /// （牙由下面那次分类注入提供）。
    ///
    /// ⚠ 分类的**依据**（⛔ 不是本判据自创）：`tests/automation.rs` 的
    /// `a_device_removal_legally_leaves_a_dangling_target_that_validate_still_accepts`
    /// 的模块文档逐字写着"`validate()` **只强制位置，不强制存在性**……否则一次合法的
    /// 设备移除就会造出一份自己校验不过的文档。存在性由唯一求值入口如实报具体错误"。
    #[test]
    fn every_reference_kind_is_either_validated_or_explicitly_existence_checked_elsewhere() {
        #[derive(Debug, PartialEq, Eq)]
        enum Policy {
            RejectedByValidate,
            ExistenceCheckedElsewhere,
        }

        let base = crate::samples::filled_project();
        base.validate().expect("基准样本必须合法");
        let track_ids: Vec<EntityId> = base.tracks.keys().copied().collect();
        let lead = *track_ids.first().expect("至少一条音轨");
        let placements_total: usize = base.tracks.values().map(|track| track.clips.len()).sum();
        assert!(placements_total > 0, "夹具必须有摆放，否则那一行是空跑");

        // (标签, 登记分类, 破坏动作)
        /// 一类引用：标签 + 登记分类 + 破坏动作。
        type ReferenceKind<'a> = (&'a str, Policy, Box<dyn Fn(&mut YebanProjectV1)>);

        let kinds: Vec<ReferenceKind<'_>> = vec![
            (
                "tracks↔master_bus_track_id",
                Policy::RejectedByValidate,
                Box::new(|doc: &mut YebanProjectV1| {
                    doc.master_bus_track_id = fixture_id(9_999);
                }),
            ),
            (
                "tracks[].folder_id→tracks",
                Policy::RejectedByValidate,
                Box::new(|doc: &mut YebanProjectV1| {
                    if let Some(track) = doc.tracks.values_mut().next() {
                        track.folder_id = Some(fixture_id(9_999));
                    }
                }),
            ),
            (
                "placement→clip_pool",
                Policy::RejectedByValidate,
                Box::new(|doc: &mut YebanProjectV1| {
                    // ⚠ 必须**逐轨找第一个摆放**（第一条音轨可能一个都没有）。
                    let mut touched = false;
                    for track in doc.tracks.values_mut() {
                        if let Some(placement) = track.clips.values_mut().next() {
                            placement.clip_id = fixture_id(9_999);
                            touched = true;
                            break;
                        }
                    }
                    assert!(touched, "变异必须真的生效（否则本行是空跑）");
                }),
            ),
            (
                "routing edges→nodes",
                Policy::RejectedByValidate,
                Box::new(|doc: &mut YebanProjectV1| {
                    let edge = doc
                        .routing_graph
                        .edges
                        .values_mut()
                        .next()
                        .expect("夹具必须有路由边");
                    edge.source_node = fixture_id(9_999);
                }),
            ),
            (
                "master_bus∈routing.nodes",
                Policy::RejectedByValidate,
                Box::new(|doc: &mut YebanProjectV1| {
                    let master = doc.master_bus_track_id;
                    doc.routing_graph.nodes.retain(|node| *node != master);
                }),
            ),
            (
                "AutomationTarget::SendGain.edge_id",
                Policy::ExistenceCheckedElsewhere,
                Box::new(move |doc: &mut YebanProjectV1| {
                    let target = crate::AutomationTarget::SendGain {
                        track_id: lead,
                        edge_id: fixture_id(9_999),
                    };
                    if let Some(track) = doc.tracks.get_mut(&lead) {
                        track.automation_lanes.insert(
                            target,
                            crate::AutomationLane {
                                points: std::collections::BTreeMap::new(),
                                ..crate::AutomationLane::implicit(target)
                            },
                        );
                    }
                }),
            ),
            (
                "AutomationTarget::DeviceParam.slot_index",
                Policy::ExistenceCheckedElsewhere,
                Box::new(move |doc: &mut YebanProjectV1| {
                    let target = crate::AutomationTarget::DeviceParam {
                        track_id: lead,
                        slot_index: 99,
                        param_index: 0,
                    };
                    if let Some(track) = doc.tracks.get_mut(&lead) {
                        track.automation_lanes.insert(
                            target,
                            crate::AutomationLane {
                                points: std::collections::BTreeMap::new(),
                                ..crate::AutomationLane::implicit(target)
                            },
                        );
                    }
                }),
            ),
            (
                "AutomationTarget::Macro.macro_index",
                Policy::ExistenceCheckedElsewhere,
                Box::new(move |doc: &mut YebanProjectV1| {
                    let target = crate::AutomationTarget::Macro {
                        track_id: lead,
                        macro_index: 99,
                    };
                    if let Some(track) = doc.tracks.get_mut(&lead) {
                        track.automation_lanes.insert(
                            target,
                            crate::AutomationLane {
                                points: std::collections::BTreeMap::new(),
                                ..crate::AutomationLane::implicit(target)
                            },
                        );
                    }
                }),
            ),
        ];

        let mut rejected = 0_usize;
        let mut elsewhere = 0_usize;
        for (label, policy, mutate) in &kinds {
            let mut doc = base.clone();
            mutate(&mut doc);
            assert_ne!(doc, base, "{label}: 变异必须真的改变了文档（防空跑）");
            let outcome = doc.validate();
            match policy {
                Policy::RejectedByValidate => {
                    assert!(
                        outcome.is_err(),
                        "{label}: 登记为 validate() 强制，实际却被接受"
                    );
                    rejected += 1;
                }
                Policy::ExistenceCheckedElsewhere => {
                    assert!(
                        outcome.is_ok(),
                        "{label}: 登记为**有意不进 validate()**，实际却被拒 —— \
                         分类与实现已经不一致，必须同步更新登记"
                    );
                    elsewhere += 1;
                }
            }
            eprintln!(
                "REF-INTEGRITY {label:42} policy={policy:?} validate={:?}",
                outcome.as_ref().err().map(|_| "Err")
            );
        }

        // ⭐ "存在性由求值入口负责"这句话必须**被证过**：三类逐条实测 `validate_against` 拒绝。
        for (label, target) in [
            (
                "AutomationTarget::SendGain.edge_id",
                crate::AutomationTarget::SendGain {
                    track_id: lead,
                    edge_id: fixture_id(9_999),
                },
            ),
            (
                "AutomationTarget::DeviceParam.slot_index",
                crate::AutomationTarget::DeviceParam {
                    track_id: lead,
                    slot_index: 99,
                    param_index: 0,
                },
            ),
            (
                "AutomationTarget::Macro.macro_index",
                crate::AutomationTarget::Macro {
                    track_id: lead,
                    macro_index: 99,
                },
            ),
        ] {
            assert!(
                target.validate_against(&base).is_err(),
                "{label}: 登记为'存在性由求值入口负责'，但 `validate_against` 竟然接受了它"
            );
        }

        eprintln!(
            "REF-INTEGRITY SUMMARY kinds={} rejected_by_validate={rejected} \
             existence_checked_elsewhere={elsewhere}",
            kinds.len()
        );
        assert_eq!(
            rejected + elsewhere,
            kinds.len(),
            "每一类都要有登记（⛔ 不许静默跳过）"
        );
    }

    /// **`ALL` 清单必须 `==` 它自己枚举的变体全集**（第 44 条：手抄清单要有对账）。
    ///
    /// 指标（对象 + 单位）：**每个"全集清单"**（单位 = 处）与其**枚举变体全集**的比对。
    /// 覆盖、互异、顺序三项都要成立。
    ///
    /// ⚠ **为什么需要**：`SampleRate::ALL` / `BlockSize::ALL` 是**手抄**清单，权威来源是
    /// 同一个文件里的枚举。枚举少一个变体 ⇒ `match` 编译不过；⭐ 但**清单少一个变体
    /// 今天没有任何东西会说话**（实测：现读一致、无守卫）。
    ///
    /// ⚠ **双向**：既判"清单里有枚举没有的"，也判"枚举有清单没有的"。
    /// ⚠ **抽取器失灵必须响亮失败**：抽不到变体即 panic（⛔ 不留永远绿的判据）。
    /// ⚠ **反向对照**：本判据自带一个局部枚举 + 四种变异（少/多/换序/重复）逐条断言被拒。
    #[test]
    fn every_all_list_equals_its_enums_variant_set() {
        fn declared_variants(src: &str, enum_name: &str) -> Vec<String> {
            let needle = format!("pub enum {enum_name} ");
            let Some(start) = src.find(&needle) else {
                panic!("抽不到枚举 {enum_name}（抽取器或枚举名已变）");
            };
            let rest = &src[start..];
            let mut depth = 0_usize;
            let mut end = 0_usize;
            for (idx, ch) in rest.char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = idx;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            assert!(end > 0, "枚举 {enum_name} 的花括号没配上");
            let body = &rest[..=end];
            let mut out: Vec<String> = Vec::new();
            for line in body.lines() {
                let Some(t) = line.strip_prefix("    ") else {
                    continue;
                };
                if t.starts_with(' ') || t.is_empty() {
                    continue;
                }
                let name: String = t
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                let after = &t[name.len()..];
                if name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    && (after.starts_with(" {") || after.starts_with(','))
                {
                    out.push(name);
                }
            }
            assert!(
                !out.is_empty(),
                "枚举 {enum_name} 抽到 0 个变体 ⇒ 抽取器失灵"
            );
            out
        }

        fn assert_all_covers(enum_name: &str, declared: &[String], list: &[String]) {
            let declared_set: std::collections::BTreeSet<&String> = declared.iter().collect();
            let list_set: std::collections::BTreeSet<&String> = list.iter().collect();
            let extra: Vec<&&String> = list_set.difference(&declared_set).collect();
            let missing: Vec<&&String> = declared_set.difference(&list_set).collect();
            assert!(
                extra.is_empty(),
                "{enum_name}::ALL 里有枚举没有的名字: {extra:?}"
            );
            assert!(
                missing.is_empty(),
                "{enum_name}::ALL 漏了枚举里的变体: {missing:?}"
            );
            assert_eq!(list.len(), declared.len(), "{enum_name}::ALL 有重复项");
            assert_eq!(
                list, declared,
                "{enum_name}::ALL 的顺序必须等于枚举声明顺序"
            );
        }

        let src = include_str!("project.rs");

        {
            #[allow(dead_code)]
            enum Probe {
                A,
                B,
                C,
            }
            let declared = vec!["A".to_owned(), "B".to_owned(), "C".to_owned()];
            assert_all_covers("Probe", &declared, &declared.clone());
            for (label, mutated) in [
                ("少一项", vec!["A".to_owned(), "B".to_owned()]),
                (
                    "多一项",
                    vec![
                        "A".to_owned(),
                        "B".to_owned(),
                        "C".to_owned(),
                        "D".to_owned(),
                    ],
                ),
                (
                    "换顺序",
                    vec!["B".to_owned(), "A".to_owned(), "C".to_owned()],
                ),
                (
                    "重复项",
                    vec!["A".to_owned(), "B".to_owned(), "B".to_owned()],
                ),
            ] {
                let result = std::panic::catch_unwind(|| {
                    assert_all_covers("Probe", &declared, &mutated);
                });
                assert!(result.is_err(), "反向对照“{label}”必须被拒");
            }
        }

        let sample_rate_declared = declared_variants(src, "SampleRate");
        let block_size_declared = declared_variants(src, "BlockSize");
        let sample_rate_all: Vec<String> =
            SampleRate::ALL.iter().map(|v| format!("{v:?}")).collect();
        let block_size_all: Vec<String> = BlockSize::ALL.iter().map(|v| format!("{v:?}")).collect();
        assert_all_covers("SampleRate", &sample_rate_declared, &sample_rate_all);
        assert_all_covers("BlockSize", &block_size_declared, &block_size_all);
        eprintln!("ALL-LIST SampleRate::ALL={sample_rate_all:?}");
        eprintln!("ALL-LIST BlockSize::ALL={block_size_all:?}");
    }

    /// 新工程写出的 `writer_version` 必须带**本次构建**的身份，而不是只重复
    /// `Cargo.toml` 里那个恒定的 `0.0.1`。
    #[test]
    fn writer_version_carries_the_build_identity() {
        let package_version = env!("CARGO_PKG_VERSION");
        assert_ne!(
            DEFAULT_WRITER_VERSION, package_version,
            "writer_version 不能只等于 workspace 包版本 —— 否则所有构建写出的工程无法区分"
        );
        assert!(
            DEFAULT_WRITER_VERSION.starts_with(&format!("{package_version}+")),
            "构建标识必须是 `{package_version}+<build>` 的 semver build metadata 形态，实际是 {DEFAULT_WRITER_VERSION}"
        );
        assert_eq!(
            YebanProjectV1::default().writer_version,
            DEFAULT_WRITER_VERSION,
            "默认工程必须把当前构建标识写进 writer_version"
        );
        eprintln!("WRITER-VERSION={DEFAULT_WRITER_VERSION}");
    }

    /// T-FIX-2003178：旧文档没有 `MidiCc.channel` ⇒ `None`（导出沿用本轨通道），
    /// 且写回时⛔ 不给旧目标补 `channel` 键，旧文档逐字节不变。
    #[test]
    fn legacy_midi_cc_target_defaults_to_none_and_stays_out_of_the_document() {
        let track_id = "01J8ZQ000000000000000000B1";
        let legacy = serde_json::json!({
            "MidiCc": { "track_id": track_id, "controller": 64 }
        });
        let target: AutomationTarget = serde_json::from_value(legacy).expect("旧目标必须能读");
        match target {
            AutomationTarget::MidiCc { channel, .. } => assert_eq!(channel, None),
            other => panic!("实得 {other:?}"),
        }
        let written = serde_json::to_value(target).expect("序列化");
        assert_eq!(
            written,
            serde_json::json!({
                "MidiCc": { "track_id": track_id, "controller": 64 }
            }),
            "旧文档写回必须没有 channel 键"
        );

        let explicit: AutomationTarget = serde_json::from_value(serde_json::json!({
            "MidiCc": { "track_id": track_id, "controller": 64, "channel": 3 }
        }))
        .expect("显式通道必须能读");
        match explicit {
            AutomationTarget::MidiCc { channel, .. } => assert_eq!(channel, Some(3)),
            other => panic!("实得 {other:?}"),
        }
    }

    /// T-FIX-2002231 / ISS-MX332OKV-A70CC3 (GREEN): an unknown top-level field carried by a
    /// file with the same `schema_version` must survive a load -> save round-trip. RED on the
    /// unpatched code (serde silently dropped it); GREEN once `#[serde(flatten)]` captures it.
    #[test]
    fn unknown_top_level_fields_survive_round_trip_and_stay_inert() {
        let extension = serde_json::json!({"enabled": true, "note": "same schema_version"});
        let mut value = serde_json::to_value(YebanProjectV1::default()).expect("to_value");
        value
            .as_object_mut()
            .expect("project is an object")
            .insert("future_writer_extension".to_owned(), extension.clone());

        let loaded: YebanProjectV1 = serde_json::from_value(value).expect("from_value");
        // Captured, not interpreted: the field does not perturb the model's own gates.
        assert_eq!(
            loaded.unknown_fields.get("future_writer_extension"),
            Some(&extension)
        );
        assert_eq!(loaded.check_readable(), Ok(()));
        assert_eq!(loaded.validate(), Ok(()));

        // Saved back verbatim: no longer lost on the next save.
        let saved = serde_json::to_value(&loaded).expect("to_value");
        assert_eq!(
            saved
                .as_object()
                .expect("project is an object")
                .get("future_writer_extension"),
            Some(&extension),
            "unknown same-version field must not be lost on save"
        );
        // The empty case stays byte-neutral for old projects: no extra key is emitted.
        let empty = serde_json::to_value(YebanProjectV1::default()).expect("to_value");
        assert!(
            empty
                .as_object()
                .expect("project is an object")
                .get("unknown_fields")
                .is_none(),
            "empty unknown_fields must not be serialized"
        );
    }
}

#[cfg(test)]
mod schema_lower_bound_tests {
    use super::*;
    #[test]
    fn schema_version_zero_is_rejected_by_check_readable() {
        let project = YebanProjectV1 {
            schema_version: 0,
            ..Default::default()
        };
        assert_eq!(
            project.check_readable(),
            Err(ModelError::SchemaVersionTooOld {
                found: 0,
                required: MIN_SCHEMA_VERSION
            }),
            "schema_version=0 不得过版本门"
        );
    }
}
