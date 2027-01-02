//! 夜半原生预制（`track.preset`）的数据层：预制文件格式 v1、轨上预制状态、

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::ids::{EntityId, bounded_echo};
use crate::project::MacroParameter;

/// 预制格式的现行 major 版本。
pub const PRESET_FORMAT_VERSION: u32 = 1;

/// 单份预制上限：64 KiB。超了拒绝保存，响亮报错。
pub const PRESET_MAX_BYTES: usize = 64 * 1024;

/// 预制显示名上限（Unicode 码点，与 MCP save_preset schema 的
/// maxLength 及轨道/片段改名口径一致，T-FIX-2020553）。
pub const PRESET_NAME_MAX_CHARS: usize = 200;

/// 预制自身 version 允许的最大 major（工厂现行最高 2.0.0；
/// 999.0.0 这类明显不支持的版本响亮拒绝，不静默应用）。
pub const PRESET_VERSION_MAX_MAJOR: u32 = 9;

/// 系统预制在仓库里的目录（只读，随发行）。
pub const FACTORY_PRESETS_DIR: &str = "assets/presets";

/// 工程包内嵌用户预制的条目名前缀（§5）：`presets/user/<id>.json`，一律 stored。
pub const EMBEDDED_USER_PRESET_PREFIX: &str = "presets/user/";

/// 预制校验失败（响亮拒绝，不静默降级、不静默回干声）。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PresetError {
    /// 单份预制超过 64 KiB。
    #[error("预制超过 64 KiB 上限（{actual} 字节）")]
    TooLarge {
        /// 实测字节数。
        actual: usize,
    },
    /// JSON 解析失败。
    #[error("预制不是合法 JSON：{detail}")]
    InvalidJson {
        /// 解析器给出的细节。
        detail: String,
    },
    /// `format` 字段缺失或不是数字。
    #[error("预制缺少数字 `format` 字段")]
    MissingFormat,
    /// major 版本比现行版本新：响亮拒绝，不静默降级。
    #[error("预制 major 版本 {found} 高于本版支持的 {supported}，拒绝读取（不静默降级）")]
    NewerMajor {
        /// 预制声明的 major 版本。
        found: u32,
        /// 本版支持的 major 版本。
        supported: u32,
    },
    /// 标识不符合 `sys:<slug>:<name>` / `user:<ulid>` 规则。
    #[error("预制标识 `{id}` 不合法（须为 sys:<乐器>:<名> 或 user:<ulid>）")]
    InvalidId {
        /// 被拒绝的标识（有界回显，T-FIX-2020737）。
        id: String,
    },
    /// 必填字段缺失或形状不对。
    #[error("预制字段 `{field}` 不合法：{detail}")]
    InvalidField {
        /// 出问题的字段名。
        field: &'static str,
        /// 细节。
        detail: String,
    },
}

/// 预制的作用域：整轨快照（track）或乐器调优（instrument）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresetScope {
    /// 整轨快照：动 instrument、strip、effects、sends、macros、mix 六类。
    Track,
    /// 乐器调优：只动 instrument、strip、sends 三类；不动混音、不动路由结构。
    #[default]
    Instrument,
}

/// 发送所用的混响器件：名字与引擎插入器件同源（`freeverb` / `convolution`），
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresetSendEffect {
    /// Freeverb 混响（引擎侧 `reverb_*` 参数）。
    Freeverb,
    /// 卷积混响（引擎侧 `conv_*` 参数）。
    Convolution,
}

/// 预制里的一条发送：目标 Aux 名与增益（dB）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetSend {
    /// 目标 Aux 名（如 `Room` / `Hall`）。
    pub aux: String,
    /// 发送增益（dB）；`None` = 单位增益。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f32>,
    /// 该发送走的效果（`freeverb` / `convolution`），仅作记录，不建设备。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<PresetSendEffect>,
}

/// 整轨快照的混音段：推子 / 声像 / 静音 / 独奏（T-FIX-2017105）。
/// 每项可缺省：旧文件只写了 `mute` / `solo`，应用时只恢复写了的项；
/// 未知键响亮拒绝，不静默丢弃已捕获字段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetMix {
    /// 推子（dB，`TrackV3::volume_db`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fader_db: Option<f32>,
    /// 声像（-1.0..=1.0，`TrackV3::pan`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f32>,
    /// 静音。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    /// 独奏。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solo: Option<bool>,
}

/// 预制混响段：**键名就是引擎参数名**（`crates/yeban-engine/src/insert.rs` §8.1）。
/// `reverb_kind` 六档：0=Room / 1=Plate / 2=Hall / 3=Spring / 4=Fdn / 5=Shimmer；
/// 前四档是 Freeverb 调音组，Fdn/Shimmer 走 8×8 Hadamard FDN。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetReverb {
    /// 房间大小。
    pub reverb_size: f32,
    /// 阻尼。
    pub reverb_damp: f32,
    /// 湿声比例。
    pub reverb_wet: f32,
    /// 预延迟（秒）。
    pub reverb_predelay_s: f32,
    /// 空间类型（0=Room / 1=Plate / 2=Hall / 3=Spring / 4=Fdn / 5=Shimmer）；缺省不写 = Room。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb_kind: Option<f32>,
    /// 混响时间 T60（秒）；缺省不写 = 由 reverb_size 决定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb_decay_s: Option<f32>,
    /// 瞬态自闪避量（0..1）；缺省不写 = 0。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb_duck: Option<f32>,
    /// 门限混响保持时间（秒，0..2）；缺省不写 = 0（关闭）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb_gate_s: Option<f32>,
    /// Shimmer/FDN 八度移调反馈量（0..1）；缺省不写 = 0。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb_shimmer: Option<f32>,
}

impl PresetReverb {
    /// 本段的参数名全集（与 JSON 键、引擎参数名同一组字符串）。
    pub const ENGINE_PARAMS: [&'static str; 9] = [
        "reverb_size",
        "reverb_damp",
        "reverb_wet",
        "reverb_predelay_s",
        "reverb_kind",
        "reverb_decay_s",
        "reverb_duck",
        "reverb_gate_s",
        "reverb_shimmer",
    ];

    /// 投影成引擎参数对（键名原样，不再加前缀）。
    #[must_use]
    pub fn param_pairs(&self) -> Vec<(String, f32)> {
        let mut pairs = vec![
            ("reverb_size".to_owned(), self.reverb_size),
            ("reverb_damp".to_owned(), self.reverb_damp),
            ("reverb_wet".to_owned(), self.reverb_wet),
            ("reverb_predelay_s".to_owned(), self.reverb_predelay_s),
        ];
        if let Some(kind) = self.reverb_kind {
            pairs.push(("reverb_kind".to_owned(), kind));
        }
        if let Some(decay_s) = self.reverb_decay_s {
            pairs.push(("reverb_decay_s".to_owned(), decay_s));
        }
        if let Some(duck) = self.reverb_duck {
            pairs.push(("reverb_duck".to_owned(), duck));
        }
        if let Some(gate_s) = self.reverb_gate_s {
            pairs.push(("reverb_gate_s".to_owned(), gate_s));
        }
        if let Some(shimmer) = self.reverb_shimmer {
            pairs.push(("reverb_shimmer".to_owned(), shimmer));
        }
        pairs
    }

    /// 从轨上 `Preset: Reverb` 设备的引擎参数名反向收段（另存预制的路径）。
    pub fn from_engine_params(params: &serde_json::Map<String, Value>) -> Result<Self, String> {
        let mut reverb_size: Option<f32> = None;
        let mut reverb_damp: Option<f32> = None;
        let mut reverb_wet: Option<f32> = None;
        let mut reverb_predelay_s: Option<f32> = None;
        let mut reverb_kind: Option<f32> = None;
        let mut reverb_decay_s: Option<f32> = None;
        let mut reverb_duck: Option<f32> = None;
        let mut reverb_gate_s: Option<f32> = None;
        let mut reverb_shimmer: Option<f32> = None;
        for (name, value) in params {
            let slot = match name.as_str() {
                "reverb_size" => &mut reverb_size,
                "reverb_damp" => &mut reverb_damp,
                "reverb_wet" | "reverb_wet_mix" => &mut reverb_wet,
                "reverb_predelay_s" | "reverb_predelay" => &mut reverb_predelay_s,
                "reverb_kind" => &mut reverb_kind,
                "reverb_decay_s" | "reverb_decay" => &mut reverb_decay_s,
                "reverb_duck" => &mut reverb_duck,
                "reverb_gate_s" | "reverb_gate" => &mut reverb_gate_s,
                "reverb_shimmer" | "shimmer" => &mut reverb_shimmer,
                other => {
                    return Err(format!(
                        "混响段含引擎不认的键 `{other}`（只认 {}）",
                        Self::ENGINE_PARAMS.join(" / ")
                    ));
                }
            };
            let number =
                some_or_return!(value.as_f64(), Err(format!("混响参数 `{name}` 不是数值")));
            #[allow(clippy::cast_possible_truncation)]
            let number = number as f32;
            if !number.is_finite() {
                return Err(format!("混响参数 `{name}` 非有限"));
            }
            *slot = Some(number);
        }
        Ok(Self {
            reverb_size: reverb_size.ok_or_else(|| "混响段缺 `reverb_size`".to_owned())?,
            reverb_damp: reverb_damp.ok_or_else(|| "混响段缺 `reverb_damp`".to_owned())?,
            reverb_wet: reverb_wet.ok_or_else(|| "混响段缺 `reverb_wet`".to_owned())?,
            reverb_predelay_s: reverb_predelay_s
                .ok_or_else(|| "混响段缺 `reverb_predelay_s`".to_owned())?,
            reverb_kind,
            reverb_decay_s,
            reverb_duck,
            reverb_gate_s,
            reverb_shimmer,
        })
    }
}

/// 预制卷积混响段：键名就是引擎参数名（`crates/yeban-engine/src/insert.rs` §9.3）。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetConvolution {
    /// 预延迟（秒）。
    pub conv_predelay_s: f32,
    /// 干声比例。
    pub conv_dry: f32,
    /// 湿声比例。
    pub conv_wet: f32,
    /// IR 增益（dB）。
    pub conv_ir_gain_db: f32,
    /// IR 衰减时间常数（秒）；缺省不写 = 引擎缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conv_ir_decay_s: Option<f32>,
    /// 内置真实空间 IR 预设（0=合成 / 1=EMT Plate / 2=Wood Studio / 3=Concert Hall / 4=Spring / 5=Chamber）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conv_ir_preset: Option<f32>,
}

impl PresetConvolution {
    /// 本段的参数名全集（含可选键）。
    pub const ENGINE_PARAMS: [&'static str; 6] = [
        "conv_predelay_s",
        "conv_dry",
        "conv_wet",
        "conv_ir_gain_db",
        "conv_ir_decay_s",
        "conv_ir_preset",
    ];

    /// 投影成引擎参数对（可选键为 `None` 时不产出）。
    #[must_use]
    pub fn param_pairs(&self) -> Vec<(String, f32)> {
        let mut pairs = vec![
            ("conv_predelay_s".to_owned(), self.conv_predelay_s),
            ("conv_dry".to_owned(), self.conv_dry),
            ("conv_wet".to_owned(), self.conv_wet),
            ("conv_ir_gain_db".to_owned(), self.conv_ir_gain_db),
        ];
        if let Some(decay_s) = self.conv_ir_decay_s {
            pairs.push(("conv_ir_decay_s".to_owned(), decay_s));
        }
        if let Some(preset) = self.conv_ir_preset {
            pairs.push(("conv_ir_preset".to_owned(), preset));
        }
        pairs
    }

    /// 从轨上 `Preset: Convolution` 设备的引擎参数名反向收段（另存预制的路径）。
    pub fn from_engine_params(params: &serde_json::Map<String, Value>) -> Result<Self, String> {
        let mut conv_predelay_s: Option<f32> = None;
        let mut conv_dry: Option<f32> = None;
        let mut conv_wet: Option<f32> = None;
        let mut conv_ir_gain_db: Option<f32> = None;
        let mut conv_ir_decay_s: Option<f32> = None;
        let mut conv_ir_preset: Option<f32> = None;
        for (name, value) in params {
            let slot = match name.as_str() {
                "conv_predelay_s" | "conv_pre_delay_s" | "conv_predelay" => &mut conv_predelay_s,
                "conv_dry" => &mut conv_dry,
                "conv_wet" | "conv_wet_mix" => &mut conv_wet,
                "conv_ir_gain_db" | "conv_ir_gain" => &mut conv_ir_gain_db,
                "conv_ir_decay_s" | "conv_ir_decay" => &mut conv_ir_decay_s,
                "conv_ir_preset" => &mut conv_ir_preset,
                other => {
                    return Err(format!(
                        "卷积段含引擎不认的键 `{other}`（只认 {}）",
                        Self::ENGINE_PARAMS.join(" / ")
                    ));
                }
            };
            let number =
                some_or_return!(value.as_f64(), Err(format!("卷积参数 `{name}` 不是数值")));
            #[allow(clippy::cast_possible_truncation)]
            let number = number as f32;
            if !number.is_finite() {
                return Err(format!("卷积参数 `{name}` 非有限"));
            }
            *slot = Some(number);
        }
        Ok(Self {
            conv_predelay_s: conv_predelay_s
                .ok_or_else(|| "卷积段缺 `conv_predelay_s`".to_owned())?,
            conv_dry: conv_dry.ok_or_else(|| "卷积段缺 `conv_dry`".to_owned())?,
            conv_wet: conv_wet.ok_or_else(|| "卷积段缺 `conv_wet`".to_owned())?,
            conv_ir_gain_db: conv_ir_gain_db
                .ok_or_else(|| "卷积段缺 `conv_ir_gain_db`".to_owned())?,
            conv_ir_decay_s,
            conv_ir_preset,
        })
    }
}

/// 预制文件 v1（JSON）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    /// 格式版本，现行值 1。
    pub format: u32,
    /// 标识：`sys:<乐器 slug>:<预制名>` 或 `user:<ulid>`。
    pub id: String,
    /// 另存时的源轨身份（区分可移植自映射与跨轨引用；旧文件缺省 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_track_id: Option<EntityId>,
    /// 显示名（可改，标识不变；凭名引用只认标识）。
    pub name: String,
    /// 适用乐器 slug（工厂 SFZ 与 `assets/samples/manifest.json` 条目一致；
    /// 内置音源为 `yeban-synth`/`yeban-modal`/`yeban-drums`/`internal`，
    /// 自定义 SFZ 为 `CUSTOM_SFZ_INSTRUMENT_SLUG`）。
    pub instrument: String,
    /// 乐器 SFZ 路径（库根相对形式，复用 `setTrackSampler` 的改写规则）。
    /// 自定义 SFZ 乐器预制（`instrument == CUSTOM_SFZ_INSTRUMENT_SLUG`）存
    /// `setTrackSampler` 绑定的原样路径（不内嵌样本：路径即乐器身份，文件
    /// 消失时 apply 响亮报 `presetSamplesMissing`，不静默回干声）。
    pub instrument_sfz: String,
    /// 采样器手动八度覆盖（半音，合法档见 `SamplerBinding::OCTAVE_OVERRIDE_STEPS`）：
    /// 自定义 SFZ 另存时与路径一起捕获，apply 时原样还原，否则同一 SFZ 会
    /// 差一个八度发声。工厂/内置预制无此字段（缺省 `None`，旧文件兼容）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument_note_octave_override: Option<i32>,
    /// 作用域：`instrument`（乐器调优）或 `track`（整轨快照）。
    #[serde(default)]
    pub scope: PresetScope,
    /// 作者。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// 预制自身版本（只改调优参数升 minor）。
    #[serde(
        default = "default_preset_version",
        skip_serializing_if = "String::is_empty"
    )]
    pub version: String,
    /// 草案标记：首批 6 件的数值全是草案值，待耳验（Wang 的耳朵为准）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub draft: bool,
    /// 通道条完整参数（`ChannelStripParams` 形状，启用开关全量写）。
    pub strip: Value,
    /// 饱和参数（完整对象；无则 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saturation: Option<Value>,
    /// 混响参数（完整对象；无则 `None`）。字段名与引擎 `reverb_*` 同源，
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb: Option<PresetReverb>,
    /// 卷积混响参数（完整对象；无则 `None`）。字段名与引擎 `conv_*` 同源，
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convolution: Option<PresetConvolution>,
    /// 延迟参数（完整对象；无则 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<Value>,
    /// 发送边表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<PresetSend>,
    /// 混音（推子 / 声像 / 静音 / 独奏；只在整轨快照里出现，应用时真实恢复）。
    /// 旧文件只有 `mute` / `solo` 两键，缺省兼容（T-FIX-2017105）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix: Option<PresetMix>,
    /// 宏数组（绑定到通道条或发送参数）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<MacroParameter>,
    /// 乐器初始 CC（控制器号 → 值，键与值均须在 MIDI CC 域 `0..=127` 内）：
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cc: BTreeMap<u8, u8>,
    /// 整轨快照捕获的**非预制设备链**（EQ、压缩器等手工插入的设备），按原
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<crate::DeviceDefinition>,
    /// 可选捕获的自动化泳道（`scope: "track"` 且 `includeAutomation: true` 时填充）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation_lanes: Vec<PresetAutomationLane>,
    /// 可选捕获的 MIDI 片段摆放（`scope: "track"` 且 `includeClips: true` 时填充）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<PresetMidiClip>,
}

/// 整轨快照中可移植的自动化泳道（目标轨道在 apply 时重绑到目标 trackId）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresetAutomationLane {
    /// 泳道种类：`"TrackVolume"` / `"TrackPan"` / `"DeviceParam"` / `"Macro"` / `"MidiCc"`。
    pub kind: String,
    /// MIDI CC 控制器号（仅 `MidiCc` 泳道）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<u8>,
    /// MIDI 通道（仅 `MidiCc` 泳道，可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// 设备槽位下标（仅 `DeviceParam` 泳道）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_index: Option<usize>,
    /// 设备参数下标（仅 `DeviceParam` 泳道）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param_index: Option<usize>,
    /// 宏下标（仅 `Macro` 泳道）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macro_index: Option<usize>,
    /// 泳道自动化点列表。
    #[serde(default)]
    pub points: Vec<crate::project::AutomationPoint>,
}

/// 整轨快照中可移植的 MIDI 片段摆放（apply 时分配新 clipId 与 placementId）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresetMidiClip {
    /// 片段显示名。
    #[serde(default)]
    pub name: String,
    /// 摆放起点（tick）。
    pub start_tick: u64,
    /// 摆放时长（tick）。
    pub duration_ticks: u64,
    /// 片段内音符列表。
    #[serde(default)]
    pub notes: Vec<crate::MidiNote>,
}

/// 预制自身版本校验：须为点分数字（1–3 段），major 在
/// 1..=PRESET_VERSION_MAX_MAJOR 内；空串按缺省兼容（旧文件）。
fn validate_preset_version(version: &str) -> Result<(), PresetError> {
    let version = version.trim();
    if version.is_empty() {
        return Ok(());
    }
    let parts: Vec<&str> = version.split(".").collect();
    let invalid = || PresetError::InvalidField {
        field: "version",
        detail: format!(
            "预制版本 `{}` 不受支持（须为点分数字且 major 在 1..={PRESET_VERSION_MAX_MAJOR} 内），拒绝静默应用",
            crate::ids::bounded_echo(version)
        ),
    };
    if parts.is_empty() || parts.len() > 3 {
        return Err(invalid());
    }
    let mut numbers = Vec::new();
    for part in &parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        numbers.push(part.parse::<u32>().map_err(|_| invalid())?);
    }
    if numbers[0] == 0 || numbers[0] > PRESET_VERSION_MAX_MAJOR {
        return Err(invalid());
    }
    Ok(())
}

/// 一份「用户初始 CC」的域校验（控制器号与值均须落在 MIDI CC 域 `0..=127`）。
pub fn validate_initial_cc(cc: &BTreeMap<u8, u8>) -> Result<(), PresetError> {
    for (controller, value) in cc {
        if *controller > 127 {
            return Err(PresetError::InvalidField {
                field: "cc",
                detail: format!("初始 CC 控制器号 {controller} 越界（合法域 0..=127）"),
            });
        }
        if *value > 127 {
            return Err(PresetError::InvalidField {
                field: "cc",
                detail: format!("初始 CC{controller} 的值 {value} 越界（合法域 0..=127）"),
            });
        }
    }
    Ok(())
}

fn default_preset_version() -> String {
    "1.0.0".to_owned()
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Preset {
    /// 校验一份预制字节（64 KiB 上限 → JSON → format → 标识 → 必填字段）。
    pub fn parse(bytes: &[u8]) -> Result<Self, PresetError> {
        if bytes.len() > PRESET_MAX_BYTES {
            return Err(PresetError::TooLarge {
                actual: bytes.len(),
            });
        }
        let value: Value =
            serde_json::from_slice(bytes).map_err(|error| PresetError::InvalidJson {
                detail: error.to_string(),
            })?;
        let format = value
            .get("format")
            .and_then(Value::as_u64)
            .ok_or(PresetError::MissingFormat)?;
        let format = u32::try_from(format).map_err(|_| PresetError::MissingFormat)?;
        if format > PRESET_FORMAT_VERSION {
            return Err(PresetError::NewerMajor {
                found: format,
                supported: PRESET_FORMAT_VERSION,
            });
        }
        if format == 0 {
            return Err(PresetError::InvalidField {
                field: "format",
                detail: "format 不得为 0".to_owned(),
            });
        }
        let preset: Self =
            serde_json::from_value(value).map_err(|error| PresetError::InvalidJson {
                detail: error.to_string(),
            })?;
        preset.validate()?;
        Ok(preset)
    }

    /// 校验已解析的预制（标识规则与必填字段）。
    pub fn validate(&self) -> Result<(), PresetError> {
        validate_preset_id(&self.id)?;
        if self.name.trim().is_empty() {
            return Err(PresetError::InvalidField {
                field: "name",
                detail: "名不得为空".to_owned(),
            });
        }
        let name_chars = self.name.chars().count();
        if name_chars > PRESET_NAME_MAX_CHARS {
            return Err(PresetError::InvalidField {
                field: "name",
                detail: format!(
                    "名过长（{name_chars} 码点，上限 {PRESET_NAME_MAX_CHARS}），拒绝无界名称写入预制库"
                ),
            });
        }
        validate_preset_version(&self.version)?;
        if self.instrument.trim().is_empty() {
            return Err(PresetError::InvalidField {
                field: "instrument",
                detail: "适用乐器不得为空".to_owned(),
            });
        }
        if self.instrument_sfz.trim().is_empty() && !is_internal_instrument_slug(&self.instrument) {
            return Err(PresetError::InvalidField {
                field: "instrument_sfz",
                detail: "乐器 SFZ 路径不得为空".to_owned(),
            });
        }
        if let Some(override_steps) = self.instrument_note_octave_override {
            if self.instrument_sfz.trim().is_empty() {
                return Err(PresetError::InvalidField {
                    field: "instrument_note_octave_override",
                    detail: "八度覆盖只对 SFZ 乐器有意义，instrument_sfz 为空时不得出现".to_owned(),
                });
            }
            if !crate::SamplerBinding::OCTAVE_OVERRIDE_STEPS.contains(&override_steps) {
                return Err(PresetError::InvalidField {
                    field: "instrument_note_octave_override",
                    detail: format!("八度覆盖 {override_steps} 不是合法八度档（-24/-12/0/12/24）"),
                });
            }
        }
        validate_initial_cc(&self.cc)?;
        validate_strip_object(&self.strip)?;
        if let Some(sat) = &self.saturation {
            validate_effect_object("saturation", sat, &ALLOWED_SATURATION_KEYS)?;
        }
        if let Some(delay) = &self.delay {
            validate_effect_object("delay", delay, &ALLOWED_DELAY_KEYS)?;
        }
        for send in &self.sends {
            if send.aux.trim().is_empty() {
                return Err(PresetError::InvalidField {
                    field: "sends",
                    detail: "发送目标 Aux 名不得为空".to_owned(),
                });
            }
            if let Some(gain_db) = send.gain_db
                && !gain_db.is_finite()
            {
                return Err(PresetError::InvalidField {
                    field: "sends",
                    detail: "发送增益必须有限".to_owned(),
                });
            }
        }
        if let Some(mix) = self.mix {
            if let Some(fader_db) = mix.fader_db
                && !(crate::automation::NOMINAL_GAIN_MIN_DB
                    ..=crate::automation::NOMINAL_GAIN_MAX_DB)
                    .contains(&fader_db)
            {
                return Err(PresetError::InvalidField {
                    field: "mix",
                    detail: format!(
                        "推子 {fader_db} dB 越界（合法域 {}..={} dB）",
                        crate::automation::NOMINAL_GAIN_MIN_DB,
                        crate::automation::NOMINAL_GAIN_MAX_DB
                    ),
                });
            }
            if let Some(pan) = mix.pan
                && !(-1.0..=1.0).contains(&pan)
            {
                return Err(PresetError::InvalidField {
                    field: "mix",
                    detail: format!("声像 {pan} 越界（合法域 -1.0..=1.0）"),
                });
            }
        }
        for (field, pairs) in [
            ("reverb", self.reverb.map(|reverb| reverb.param_pairs())),
            (
                "convolution",
                self.convolution
                    .map(|convolution| convolution.param_pairs()),
            ),
        ] {
            for (name, value) in pairs.into_iter().flatten() {
                if !value.is_finite() {
                    return Err(PresetError::InvalidField {
                        field,
                        detail: format!("参数 `{name}` 必须有限"),
                    });
                }
            }
        }
        for device in &self.devices {
            device.validate().map_err(|err| PresetError::InvalidField {
                field: "devices",
                detail: err.to_string(),
            })?;
            if let Some(ir) = device.ir_asset.as_deref()
                && let Some(slug) = ir.strip_prefix("ir:")
                && (slug.is_empty()
                    || slug.contains('/')
                    || slug.contains('\\')
                    || slug.contains(".."))
            {
                return Err(PresetError::InvalidField {
                    field: "devices",
                    detail: format!("设备 `{}` 的内置 IR 标识 `{ir}` 不合法", device.name),
                });
            }
        }
        Ok(())
    }

    /// 是否系统预制（`sys:` 开头）。
    #[must_use]
    pub fn is_system(&self) -> bool {
        self.id.starts_with("sys:")
    }
}

const ALLOWED_STRIP_NUM_KEYS: [&str; 6] = [
    "input_gain_db",
    "output_gain_db",
    "width",
    "mono_below_hz",
    "ms_mid_gain_db",
    "ms_mid_freq_hz",
];

const ALLOWED_STRIP_BOOL_KEYS: [&str; 3] = ["eq_enabled", "filter_enabled", "compressor_enabled"];

const ALLOWED_STRIP_HPF_KEYS: [&str; 1] = ["freq_hz"];

const ALLOWED_STRIP_EQ_KEYS: [&str; 7] = [
    "low_gain",
    "low_freq",
    "mid_gain",
    "mid_freq",
    "mid_q",
    "high_gain",
    "high_freq",
];

const ALLOWED_STRIP_FILTER_KEYS: [&str; 3] = ["cutoff_hz", "resonance", "drive"];

const ALLOWED_STRIP_COMPRESSOR_KEYS: [&str; 7] = [
    "threshold_db",
    "ratio",
    "knee_db",
    "detector_s",
    "attack_s",
    "release_s",
    "makeup_db",
];

const ALLOWED_STRIP_DYN_EQ_KEYS: [&str; 5] =
    ["freq_hz", "threshold_db", "max_cut_db", "q", "ratio"];

const ALLOWED_SATURATION_KEYS: [&str; 10] = [
    "drive",
    "mix",
    "trim_db",
    "hf_hz",
    "asym",
    "wow_rate_hz",
    "wow_depth_ms",
    "flutter_rate_hz",
    "flutter_depth_ms",
    "seed",
];

const ALLOWED_DELAY_KEYS: [&str; 15] = [
    "time_s",
    "time",
    "feedback",
    "fb",
    "mix",
    "wet",
    "damp",
    "damping",
    "ping_pong",
    "pingpong",
    "sync_enabled",
    "sync",
    "sync_num",
    "sync_den",
    "sync_dotted",
];

/// Delay 开关类键（T-FIX-2020336）：规范形态是数值（工厂预制 `ping_pong: 1.0`），
/// 但旧版 `save_preset` 把 `ping_pong` 写成 JSON 布尔，导致自家文件被
/// `list_presets` 跳过、`apply_preset` 判损坏。读侧对这组键兼容布尔
/// （`true`→1.0、`false`→0.0），校验与 apply 扁平化共用此单一定义；
/// 写侧一律写数值。
const DELAY_BOOL_KEYS: [&str; 5] = [
    "ping_pong",
    "pingpong",
    "sync_enabled",
    "sync",
    "sync_dotted",
];

/// 取 delay 段一个键的数值：数值原样，开关类键的旧布尔形态折 1.0/0.0，
/// 其余类型返回 `None`（由调用方响亮拒绝/不产出参数对）。
fn delay_value_as_f64(key: &str, value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| {
        DELAY_BOOL_KEYS
            .contains(&key)
            .then(|| value.as_bool())
            .flatten()
            .map(|flag| if flag { 1.0 } else { 0.0 })
    })
}

fn validate_numeric_subobject(
    section: &'static str,
    group: &str,
    value: &Value,
    allowed: &[&str],
) -> Result<(), PresetError> {
    let map = value.as_object().ok_or_else(|| PresetError::InvalidField {
        field: section,
        detail: format!("`{section}.{group}` 必须是对象"),
    })?;
    for (k, v) in map {
        if !allowed.contains(&k.as_str()) {
            return Err(PresetError::InvalidField {
                field: section,
                detail: format!(
                    "含未知键 `{section}.{group}.{k}`（允许：{}）",
                    allowed.join(" / ")
                ),
            });
        }
        let Some(num) = v.as_f64() else {
            return Err(PresetError::InvalidField {
                field: section,
                detail: format!("`{section}.{group}.{k}` 必须是数值"),
            });
        };
        if !num.is_finite() {
            return Err(PresetError::InvalidField {
                field: section,
                detail: format!("`{section}.{group}.{k}` 必须有限"),
            });
        }
    }
    Ok(())
}

fn validate_strip_object(strip: &Value) -> Result<(), PresetError> {
    let map = strip.as_object().ok_or_else(|| PresetError::InvalidField {
        field: "strip",
        detail: "通道条必须是对象（完整 ChannelStripParams）".to_owned(),
    })?;
    for (k, v) in map {
        match k.as_str() {
            key if ALLOWED_STRIP_NUM_KEYS.contains(&key) => {
                let Some(num) = v.as_f64() else {
                    return Err(PresetError::InvalidField {
                        field: "strip",
                        detail: format!("`strip.{k}` 必须是数值"),
                    });
                };
                if !num.is_finite() {
                    return Err(PresetError::InvalidField {
                        field: "strip",
                        detail: format!("`strip.{k}` 必须有限"),
                    });
                }
            }
            key if ALLOWED_STRIP_BOOL_KEYS.contains(&key) => {
                if !v.is_boolean() {
                    return Err(PresetError::InvalidField {
                        field: "strip",
                        detail: format!("`strip.{k}` 必须是布尔值"),
                    });
                }
            }
            "hpf" => validate_numeric_subobject("strip", "hpf", v, &ALLOWED_STRIP_HPF_KEYS)?,
            "eq" => validate_numeric_subobject("strip", "eq", v, &ALLOWED_STRIP_EQ_KEYS)?,
            "filter" => {
                validate_numeric_subobject("strip", "filter", v, &ALLOWED_STRIP_FILTER_KEYS)?;
            }
            "compressor" => {
                validate_numeric_subobject(
                    "strip",
                    "compressor",
                    v,
                    &ALLOWED_STRIP_COMPRESSOR_KEYS,
                )?;
            }
            "dyn_eq" => {
                // upward 是布尔开关（deq_upward），其余键须为数值。
                let mut numeric = v.clone();
                if let Some(map) = numeric.as_object_mut()
                    && let Some(upward) = map.remove("upward")
                    && !upward.is_boolean()
                {
                    return Err(PresetError::InvalidField {
                        field: "strip",
                        detail: "`strip.dyn_eq.upward` 必须是布尔".to_owned(),
                    });
                }
                validate_numeric_subobject(
                    "strip",
                    "dyn_eq",
                    &numeric,
                    &ALLOWED_STRIP_DYN_EQ_KEYS,
                )?;
            }
            other => {
                return Err(PresetError::InvalidField {
                    field: "strip",
                    detail: format!("通道条含未知键 `strip.{other}`，拒绝静默丢弃"),
                });
            }
        }
    }
    Ok(())
}

fn validate_effect_object(
    field: &'static str,
    value: &Value,
    allowed: &[&str],
) -> Result<(), PresetError> {
    let map = value.as_object().ok_or_else(|| PresetError::InvalidField {
        field,
        detail: format!("`{field}` 必须是对象"),
    })?;
    for (k, v) in map {
        if !allowed.contains(&k.as_str()) {
            return Err(PresetError::InvalidField {
                field,
                detail: format!("`{field}` 含未知键 `{k}`（允许：{}）", allowed.join(" / ")),
            });
        }
        let num = if field == "delay" {
            delay_value_as_f64(k, v)
        } else {
            v.as_f64()
        };
        let Some(num) = num else {
            return Err(PresetError::InvalidField {
                field,
                detail: format!("`{field}.{k}` 必须是数值"),
            });
        };
        if !num.is_finite() {
            return Err(PresetError::InvalidField {
                field,
                detail: format!("`{field}.{k}` 必须有限"),
            });
        }
    }
    Ok(())
}

/// 校验预制标识：`sys:<slug>:<name>` 或 `user:<ulid>`。
pub fn validate_preset_id(id: &str) -> Result<(), PresetError> {
    let has_bad_chars = |s: &str| {
        s.is_empty()
            || s.contains('\\')
            || s.contains('/')
            || s.contains("..")
            || s.chars().any(char::is_control)
    };
    let ok = if let Some(rest) = id.strip_prefix("sys:") {
        let mut parts = rest.split(':');
        let slug = parts.next().unwrap_or_default();
        let name = parts.next().unwrap_or_default();
        !has_bad_chars(slug) && !has_bad_chars(name) && parts.next().is_none()
    } else if let Some(rest) = id.strip_prefix("user:") {
        !has_bad_chars(rest) && !rest.contains(':')
    } else {
        false
    };
    if ok {
        Ok(())
    } else {
        Err(PresetError::InvalidId {
            id: bounded_echo(id),
        })
    }
}

/// 自定义 SFZ 乐器预制的 instrument slug（T-FIX-2020337）：不在工厂登记里
/// 的用户 SFZ 以此 slug + `instrument_sfz` 原样路径保存/列出/应用。
pub const CUSTOM_SFZ_INSTRUMENT_SLUG: &str = "custom-sfz";

/// 判断乐器 slug 是否为内置非采样器音源（无外部 SFZ 依赖，开箱即用）。
#[must_use]
pub fn is_internal_instrument_slug(slug: &str) -> bool {
    matches!(
        slug,
        "internal" | "yeban-synth" | "yeban-modal" | "yeban-folk" | "yeban-drums"
    )
}

/// 工厂预制的标识（内置零下载音源 + 已登记 SFZ 乐器多风格预制；与 `assets/presets/` 目录的对账判据在 yeban-mcp）。
pub const FACTORY_PRESET_IDS: [&str; 279] = [
    // 内置合成器（yeban-synth，零下载开箱即用）
    "sys:yeban-synth:warm-analog-pad",
    "sys:yeban-synth:hollow-lead",
    "sys:yeban-synth:warm-organ",
    "sys:yeban-synth:fm-bell",
    "sys:yeban-synth:glass-pluck",
    "sys:yeban-synth:sub-bass",
    "sys:yeban-synth:supersaw-lead",
    "sys:yeban-synth:acid-bass",
    "sys:yeban-synth:warm-ep",
    // 内置模态共振器（yeban-modal，4 件，覆盖 弦/梁/膜/板 四种物理模型）
    "sys:yeban-modal:plucked-string",
    "sys:yeban-modal:marimba-bar",
    "sys:yeban-modal:concert-timpani",
    "sys:yeban-modal:glass-plate",
    "sys:yeban-modal:pluck-harp",
    // 内置合成鼓机（yeban-drums，4 件，零下载开箱即用）
    "sys:yeban-drums:drums-808-trap",
    "sys:yeban-drums:drums-909-techno",
    "sys:yeban-drums:drums-lofi-dusty",
    "sys:yeban-drums:drums-pop-punchy",
    // 30 件已登记 SFZ 采样乐器（每乐器 1 件默认耳验预制）
    "sys:salamander-grand:piano-warm-room",
    "sys:karoryfer-bigcat-cello:cello-warm-hall",
    "sys:freepats-spanish-classical-guitar:guitar-warm-room",
    "sys:ixox-flute:flute-airy-hall",
    "sys:karoryfer-bear-sax:sax-warm-room",
    "sys:karoryfer-big-rusty-drums:drums-punchy-room",
    "sys:aliexpress-erhu:erhu-silk-hall",
    "sys:body-percussion:body-perc-tight-room",
    "sys:cithara-barbarica:cithara-ancient-hall",
    "sys:discord-gm-sitar:sitar-shimmer-hall",
    "sys:dsmolken-double-bass:double-bass-warm-hall",
    "sys:freepats-button-accordion-hn:accordion-warm-room",
    "sys:freepats-drawbar-organ:drawbar-organ-rotary-room",
    "sys:freepats-electric-bass-yr:electric-bass-punchy",
    "sys:freepats-fsbs-dist2:dist-guitar-crunch-room",
    "sys:freepats-percussive-organ:percussive-organ-warm-room",
    "sys:ganjo:ganjo-bright-room",
    "sys:hungarian-zither:zither-airy-hall",
    "sys:karoryfer-272-merry-orks:merry-orks-epic-hall",
    "sys:karoryfer-black-and-blue-basses:black-blue-bass-deep",
    "sys:karoryfer-cowsynth:cowsynth-retro-room",
    "sys:karoryfer-emilyguitar:emily-guitar-clean-room",
    "sys:karoryfer-meatbass:meatbass-arco-hall",
    "sys:karoryfer-pastabass:pastabass-tight-groove",
    "sys:karoryfer-squidpipes:squidpipes-highland-hall",
    "sys:karoryfer-string-cyborgs:string-cyborgs-cinematic-hall",
    "sys:mtg-solo-sax:soprano-sax-silky-room",
    "sys:vcsl:vcsl-orchestral-hall",
    "sys:virtuosity-drums-basic:virtuosity-drums-studio",
    "sys:vsco2ce:vsco2ce-orchestral-hall",
    // 扩展常用乐器多风格预制（808/909、合成贝斯/键盘、物理建模吉他/贝斯、真鼓、电吉他、木吉他、贝斯、钢琴）
    "sys:yeban-drums:drums-808-boombap",
    "sys:yeban-drums:drums-808-drill",
    "sys:yeban-drums:drums-808-rnb-smooth",
    "sys:yeban-drums:drums-808-phonk",
    "sys:yeban-drums:drums-808-electro",
    "sys:yeban-drums:drums-909-house",
    "sys:yeban-drums:drums-909-acid",
    "sys:yeban-drums:drums-909-industrial",
    "sys:yeban-drums:drums-909-ukg",
    "sys:yeban-drums:drums-909-trance",
    "sys:yeban-synth:reese-bass",
    "sys:yeban-synth:moog-funk-bass",
    "sys:yeban-synth:fm-slap-bass",
    "sys:yeban-synth:ukg-organ-bass",
    "sys:yeban-synth:wobble-sub-bass",
    "sys:yeban-synth:lofi-rhodes",
    "sys:yeban-synth:funk-clavinet",
    "sys:yeban-synth:analog-brass-stab",
    "sys:yeban-synth:dream-shoegaze-pad",
    "sys:yeban-synth:guitar-chorus-pluck",
    "sys:yeban-modal:acoustic-steel-guitar",
    "sys:yeban-modal:nylon-classical-guitar",
    "sys:yeban-modal:electric-guitar-clean",
    "sys:yeban-modal:electric-guitar-crunch",
    "sys:yeban-modal:electric-guitar-ambient",
    "sys:yeban-modal:upright-plucked-bass",
    "sys:yeban-modal:fretless-woody-bass",
    "sys:yeban-modal:kalimba-warm-tine",
    "sys:virtuosity-drums-basic:virtuosity-drums-funk-dry",
    "sys:virtuosity-drums-basic:virtuosity-drums-rock-arena",
    "sys:virtuosity-drums-basic:virtuosity-drums-jazz-warm",
    "sys:virtuosity-drums-basic:virtuosity-drums-lofi-break",
    "sys:karoryfer-emilyguitar:emily-guitar-jazz-hollow",
    "sys:karoryfer-emilyguitar:emily-guitar-funk-strat",
    "sys:karoryfer-emilyguitar:emily-guitar-indie-chorus",
    "sys:karoryfer-emilyguitar:emily-guitar-blues-edge",
    "sys:karoryfer-emilyguitar:emily-guitar-ambient-shimmer",
    "sys:freepats-fsbs-dist2:dist-guitar-blues-overdrive",
    "sys:freepats-fsbs-dist2:dist-guitar-rock-rhythm",
    "sys:freepats-fsbs-dist2:dist-guitar-metal-tight",
    "sys:freepats-fsbs-dist2:dist-guitar-punk-raw",
    "sys:freepats-fsbs-dist2:dist-guitar-solo-lead",
    "sys:freepats-spanish-classical-guitar:guitar-fingerpick-intimate",
    "sys:freepats-spanish-classical-guitar:guitar-pop-strum-bright",
    "sys:freepats-spanish-classical-guitar:guitar-lofi-vintage",
    "sys:freepats-electric-bass-yr:electric-bass-motown-warm",
    "sys:freepats-electric-bass-yr:electric-bass-funk-slap",
    "sys:freepats-electric-bass-yr:electric-bass-rock-pick",
    "sys:karoryfer-pastabass:pastabass-neosoul-muted",
    "sys:karoryfer-pastabass:pastabass-disco-bright",
    "sys:karoryfer-black-and-blue-basses:black-blue-bass-dub-sub",
    "sys:karoryfer-black-and-blue-basses:black-blue-bass-fuzz-grit",
    "sys:dsmolken-double-bass:double-bass-jazz-club",
    "sys:salamander-grand:piano-pop-bright",
    "sys:salamander-grand:piano-lofi-felt",
    "sys:yeban-synth:303-acid-squelch",
    "sys:yeban-synth:303-acid-square",
    "sys:yeban-synth:303-acid-distorted",
    "sys:yeban-synth:303-acid-liquid",
    "sys:yeban-synth:ep-rhodes-mk1",
    "sys:yeban-synth:ep-wurlitzer-200a",
    "sys:yeban-synth:ep-dx7-ballad",
    "sys:yeban-synth:ep-neosoul-velvet",
    "sys:yeban-synth:ep-cp80-pop",
    "sys:yeban-synth:juno-106-pad",
    "sys:yeban-synth:juno-106-pluck",
    "sys:yeban-synth:prophet-poly-keys",
    "sys:yeban-synth:obx-jump-brass",
    "sys:yeban-synth:b3-gospel-organ",
    "sys:yeban-synth:fm-pop-marimba-pluck",
    "sys:yeban-synth:80s-synthwave-lead",
    "sys:yeban-synth:dreamy-bell-keys",
    "sys:yeban-synth:warm-string-machine",
    "sys:yeban-synth:minimoog-mono-lead",
    "sys:yeban-synth:cs80-blade-brass",
    "sys:yeban-synth:juno-sub-bass",
    "sys:yeban-synth:house-m1-organ-bass",
    "sys:yeban-synth:rave-hoover-lead",
    "sys:yeban-synth:cyberpunk-arp-bass",
    "sys:yeban-synth:lo-fi-tape-keys",
    "sys:yeban-synth:future-bass-supersaw",
    "sys:yeban-drums:drums-linndrum-80s",
    "sys:yeban-drums:drums-707-house",
    "sys:yeban-drums:drums-cr78-vintage",
    "sys:yeban-drums:drums-dnb-break",
    "sys:yeban-drums:drums-afrobeats-warm",
    "sys:yeban-modal:guzheng-silk-pluck",
    "sys:yeban-modal:pipa-crisp-pluck",
    "sys:yeban-modal:vibraphone-jazz-warm",
    "sys:yeban-modal:celesta-music-box",
    "sys:yeban-modal:steel-pan-island",
    "sys:yeban-synth:erhu-bowed-lead",
    "sys:yeban-modal:guqin-deep-silk",
    "sys:yeban-modal:sitar-jawari-pluck",
    "sys:yeban-modal:djembe-hand-drum",
    "sys:yeban-modal:yangqin-bamboo-dulcimer",
    "sys:yeban-modal:bianzhong-bronze-bell",
    "sys:yeban-modal:shamisen-bachi-pluck",
    "sys:yeban-modal:gamelan-bronze-bar",
    "sys:yeban-synth:neuro-dnb-bass",
    "sys:yeban-synth:modern-pluck-lead",
    "sys:yeban-synth:uk-drill-808-bass",
    "sys:yeban-synth:melodic-techno-lead",
    "sys:yeban-synth:dubstep-growl-bass",
    "sys:yeban-synth:deep-house-chord-stab",
    "sys:yeban-synth:hyperpop-glitch-lead",
    "sys:yeban-synth:ethereal-shimmer-pad",
    // 影视配乐 / 世界物理建模 / 鼓机流派 / 混音总线链 / SFZ 风格变体（+50 件）
    "sys:karoryfer-bigcat-cello:cello-dark-trailer",
    "sys:karoryfer-bigcat-cello:cello-dry-solo",
    "sys:freepats-drawbar-organ:drawbar-organ-gospel-drive",
    "sys:freepats-drawbar-organ:drawbar-organ-jazz-warm",
    "sys:yeban-drums:drums-606-minimal",
    "sys:yeban-drums:drums-amapiano-log",
    "sys:yeban-drums:drums-bossa-latin",
    "sys:yeban-drums:drums-dmx-hiphop",
    "sys:yeban-drums:drums-reggaeton-dembow",
    "sys:yeban-drums:drums-rock-metal-tight",
    "sys:yeban-drums:drums-synthwave-gated",
    "sys:aliexpress-erhu:erhu-cinematic-wide",
    "sys:aliexpress-erhu:erhu-dry-studio",
    "sys:ixox-flute:flute-dreamy-lofi",
    "sys:ixox-flute:flute-intimate-dry",
    "sys:internal:bus-drum-glue",
    "sys:internal:bus-lofi-tape",
    "sys:internal:master-polish-warm",
    "sys:internal:mix-bus-multiband-glue",
    "sys:internal:mix-master-ms-truepeak",
    "sys:internal:legacy-master-tanh-2x",
    "sys:internal:mix-rock-guitar-amp-cab",
    "sys:internal:mix-shimmer-fdn-space",
    "sys:internal:mix-vocal-microshift-deesser",
    "sys:internal:vocal-podcast-clean",
    "sys:internal:vocal-pop-bright",
    "sys:internal:vocal-rap-punchy",
    "sys:yeban-modal:banjo-bluegrass-twang",
    "sys:yeban-modal:cajon-wood-box",
    "sys:yeban-modal:handpan-ambient-shell",
    "sys:yeban-modal:koto-silk-pluck",
    "sys:yeban-modal:oud-arabic-lute",
    "sys:yeban-modal:tabla-dayan-bayan",
    "sys:yeban-modal:taiko-thunder-drum",
    "sys:yeban-modal:tubular-bells-chime",
    "sys:yeban-modal:ukulele-island-strum",
    "sys:freepats-percussive-organ:percussive-organ-funk-grit",
    "sys:freepats-percussive-organ:percussive-organ-reggae-dub",
    "sys:salamander-grand:piano-cinematic-hall",
    "sys:salamander-grand:piano-jazz-club",
    "sys:karoryfer-bear-sax:sax-citypop-bright",
    "sys:karoryfer-bear-sax:sax-jazz-club",
    "sys:mtg-solo-sax:soprano-sax-dry-studio",
    "sys:mtg-solo-sax:soprano-sax-noir-hall",
    "sys:yeban-synth:bamboo-flute-lead",
    "sys:yeban-synth:cinematic-dark-drone",
    "sys:yeban-synth:cinematic-sub-drop",
    "sys:yeban-synth:dark-bowed-cello",
    "sys:yeban-synth:epic-braam-brass",
    "sys:yeban-synth:ethereal-vocal-choir",
    "sys:yeban-synth:scifi-tension-arp",
    "sys:yeban-synth:tension-riser-sweep",
    "sys:vcsl:vcsl-dry-orchestral",
    "sys:vcsl:vcsl-epic-trailer",
    "sys:vsco2ce:strings-intimate-dry",
    "sys:vsco2ce:strings-lofi-cinema",
    // Studio 效果器与内置 CC0 WAV IR 示范整轨预制（4 件，零下载开箱即用）
    "sys:internal:studio-vocal-lead-chain",
    "sys:internal:studio-vocal-octave-layer",
    "sys:internal:studio-guitar-crunch-v30",
    "sys:internal:studio-bass-svt-multiband",
    // Batch 23 零下载核心声部补齐（15 件，开箱即用，无外部采样依赖）
    "sys:yeban-synth:acoustic-grand-piano",
    "sys:yeban-synth:solo-violin-bowed",
    "sys:yeban-synth:warm-viola-strings",
    "sys:yeban-synth:clarinet-warm-wood",
    "sys:yeban-synth:oboe-reedy-solo",
    "sys:yeban-synth:bassoon-deep-reed",
    "sys:yeban-synth:french-horn-warm",
    "sys:yeban-synth:alto-sax-warm",
    "sys:yeban-synth:accordion-musette",
    "sys:yeban-synth:blues-harmonica-reed",
    "sys:yeban-synth:cathedral-pipe-organ",
    "sys:yeban-modal:conga-hand-drum",
    "sys:yeban-synth:shaker-percussion",
    "sys:yeban-synth:tambourine-jingle",
    "sys:yeban-synth:hand-clap-percussion",
    // Batch 23 补缺：长号 / 英国管 / 木琴（零下载内置预制）
    "sys:yeban-synth:trombone-warm",
    "sys:yeban-synth:english-horn-warm",
    "sys:yeban-modal:xylophone-bright",
    // 46 件耦合物理建模乐器（39 民乐/唐乐 yeban-folk + 7 西方耦合引擎 yeban-modal）
    "sys:yeban-folk:erhu-concert",
    "sys:yeban-folk:morin-khuur",
    "sys:yeban-folk:dizi-qudi",
    "sys:yeban-folk:xiao-bamboo",
    "sys:yeban-folk:taoxun-vessel",
    "sys:yeban-folk:guqin-silk",
    "sys:yeban-folk:pipa-lute",
    "sys:yeban-folk:suona-shawm",
    "sys:yeban-folk:zhongruan-lute",
    "sys:yeban-folk:sanxian-lute",
    "sys:yeban-folk:miao-datongxiao",
    "sys:yeban-folk:lusheng-reedpipe",
    "sys:yeban-folk:hulusi-gourd",
    "sys:yeban-folk:bawu-reedpipe",
    "sys:yeban-folk:bianzhong-bell",
    "sys:yeban-folk:bianqing-chime",
    "sys:yeban-folk:guzheng-silk",
    "sys:yeban-folk:tang-quxiang-pipa",
    "sys:yeban-folk:tang-wuxian-pipa",
    "sys:yeban-folk:tang-hengdi",
    "sys:yeban-folk:tang-paiban",
    "sys:yeban-folk:tang-geban",
    "sys:yeban-folk:tang-se",
    "sys:yeban-folk:tang-konghou",
    "sys:yeban-folk:tang-bili",
    "sys:yeban-folk:tang-qiangdi",
    "sys:yeban-folk:tang-sheng",
    "sys:yeban-folk:tang-fangxiang",
    "sys:yeban-folk:tang-jiegu",
    "sys:yeban-folk:tang-zheng",
    "sys:yeban-folk:tang-ruanxian",
    "sys:yeban-folk:tang-paixiao",
    "sys:yeban-folk:tang-dongxiao",
    "sys:yeban-folk:tang-tongbo",
    "sys:yeban-folk:tang-maoyuangu",
    "sys:yeban-folk:tang-dutangu",
    "sys:yeban-folk:tang-dalagu",
    "sys:yeban-folk:tang-jilougu",
    "sys:yeban-folk:tang-bei",
    "sys:yeban-modal:coupled-concert-grand",
    "sys:yeban-modal:coupled-nylon-guitar",
    "sys:yeban-modal:coupled-rosewood-marimba",
    "sys:yeban-modal:coupled-rhodes-tine",
    "sys:yeban-modal:coupled-chamber-cello",
    "sys:yeban-modal:coupled-bronze-bell",
    "sys:yeban-modal:coupled-concert-timpani",
];

/// 某标识是不是工厂预制之一。
#[must_use]
pub fn is_factory_preset(id: &str) -> bool {
    FACTORY_PRESET_IDS.contains(&id)
}

/// 乐器 slug → 该乐器的默认系统预制标识（每乐器至多一个默认标记）。
#[must_use]
pub fn default_preset_id_for_instrument(slug: &str) -> Option<&'static str> {
    match slug {
        "yeban-synth" => Some("sys:yeban-synth:warm-analog-pad"),
        "yeban-modal" => Some("sys:yeban-modal:plucked-string"),
        "yeban-folk" => Some("sys:yeban-folk:erhu-concert"),
        "yeban-drums" => Some("sys:yeban-drums:drums-pop-punchy"),
        "salamander-grand" => Some("sys:salamander-grand:piano-warm-room"),
        "karoryfer-bigcat-cello" => Some("sys:karoryfer-bigcat-cello:cello-warm-hall"),
        "freepats-spanish-classical-guitar" => {
            Some("sys:freepats-spanish-classical-guitar:guitar-warm-room")
        }
        "ixox-flute" => Some("sys:ixox-flute:flute-airy-hall"),
        "karoryfer-bear-sax" => Some("sys:karoryfer-bear-sax:sax-warm-room"),
        "karoryfer-big-rusty-drums" => Some("sys:karoryfer-big-rusty-drums:drums-punchy-room"),
        "aliexpress-erhu" => Some("sys:aliexpress-erhu:erhu-silk-hall"),
        "body-percussion" => Some("sys:body-percussion:body-perc-tight-room"),
        "cithara-barbarica" => Some("sys:cithara-barbarica:cithara-ancient-hall"),
        "discord-gm-sitar" => Some("sys:discord-gm-sitar:sitar-shimmer-hall"),
        "dsmolken-double-bass" => Some("sys:dsmolken-double-bass:double-bass-warm-hall"),
        "freepats-button-accordion-hn" => {
            Some("sys:freepats-button-accordion-hn:accordion-warm-room")
        }
        "freepats-drawbar-organ" => Some("sys:freepats-drawbar-organ:drawbar-organ-rotary-room"),
        "freepats-electric-bass-yr" => Some("sys:freepats-electric-bass-yr:electric-bass-punchy"),
        "freepats-fsbs-dist2" => Some("sys:freepats-fsbs-dist2:dist-guitar-crunch-room"),
        "freepats-percussive-organ" => {
            Some("sys:freepats-percussive-organ:percussive-organ-warm-room")
        }
        "ganjo" => Some("sys:ganjo:ganjo-bright-room"),
        "hungarian-zither" => Some("sys:hungarian-zither:zither-airy-hall"),
        "karoryfer-272-merry-orks" => Some("sys:karoryfer-272-merry-orks:merry-orks-epic-hall"),
        "karoryfer-black-and-blue-basses" => {
            Some("sys:karoryfer-black-and-blue-basses:black-blue-bass-deep")
        }
        "karoryfer-cowsynth" => Some("sys:karoryfer-cowsynth:cowsynth-retro-room"),
        "karoryfer-emilyguitar" => Some("sys:karoryfer-emilyguitar:emily-guitar-clean-room"),
        "karoryfer-meatbass" => Some("sys:karoryfer-meatbass:meatbass-arco-hall"),
        "karoryfer-pastabass" => Some("sys:karoryfer-pastabass:pastabass-tight-groove"),
        "karoryfer-squidpipes" => Some("sys:karoryfer-squidpipes:squidpipes-highland-hall"),
        "karoryfer-string-cyborgs" => {
            Some("sys:karoryfer-string-cyborgs:string-cyborgs-cinematic-hall")
        }
        "mtg-solo-sax" => Some("sys:mtg-solo-sax:soprano-sax-silky-room"),
        "vcsl" => Some("sys:vcsl:vcsl-orchestral-hall"),
        "virtuosity-drums-basic" => Some("sys:virtuosity-drums-basic:virtuosity-drums-studio"),
        "vsco2ce" => Some("sys:vsco2ce:vsco2ce-orchestral-hall"),
        _ => None,
    }
}

/// 所有已登记 SFZ 乐器的 `(slug, 主 SFZ 路径, 目录名)`。
const SFZ_INSTRUMENT_TABLE: [(&str, &str, &str); 30] = [
    (
        "salamander-grand",
        "assets/samples/salamander-grand/Salamander Grand Piano V3.sfz",
        "salamander-grand",
    ),
    (
        "karoryfer-bigcat-cello",
        "assets/samples/karoryfer-bigcat-cello/Programs/01- Bowed (velocity layer).sfz",
        "karoryfer-bigcat-cello",
    ),
    (
        "freepats-spanish-classical-guitar",
        "assets/samples/freepats-spanish-classical-guitar/SpanishClassicalGuitar-20190618.sfz",
        "freepats-spanish-classical-guitar",
    ),
    (
        "ixox-flute",
        "assets/samples/ixox-flute/Ixox Flute.sfz",
        "ixox-flute",
    ),
    (
        "karoryfer-bear-sax",
        "assets/samples/karoryfer-bear-sax/Programs/1-solo-mono.sfz",
        "karoryfer-bear-sax",
    ),
    (
        "karoryfer-big-rusty-drums",
        "assets/samples/karoryfer-big-rusty-drums/Programs/01-full.sfz",
        "karoryfer-big-rusty-drums",
    ),
    (
        "aliexpress-erhu",
        "assets/samples/aliexpress-erhu/Programs/02-erhu_long.sfz",
        "aliexpress-erhu",
    ),
    (
        "body-percussion",
        "assets/samples/body-percussion/Programs/body.sfz",
        "body-percussion",
    ),
    (
        "cithara-barbarica",
        "assets/samples/cithara-barbarica/Programs/02-cithara_barbarica_finger.sfz",
        "cithara-barbarica",
    ),
    (
        "discord-gm-sitar",
        "assets/samples/discord-gm-sitar/Discord GM/Melodic/105-Sitar.sfz",
        "discord-gm-sitar",
    ),
    (
        "dsmolken-double-bass",
        "assets/samples/dsmolken-double-bass/d_smolken_rubner_bass_arco.sfz",
        "dsmolken-double-bass",
    ),
    (
        "freepats-button-accordion-hn",
        "assets/samples/freepats-button-accordion-hn/PRESET Button Accordion HN tuned.sfz",
        "freepats-button-accordion-hn",
    ),
    (
        "freepats-drawbar-organ",
        "assets/samples/freepats-drawbar-organ/DrawbarOrganEmulation-SFZ-20190712/DrawbarOrganEmulation-20190712.sfz",
        "freepats-drawbar-organ",
    ),
    (
        "freepats-electric-bass-yr",
        "assets/samples/freepats-electric-bass-yr/FingerBassYR 20190930.sfz",
        "freepats-electric-bass-yr",
    ),
    (
        "freepats-fsbs-dist2",
        "assets/samples/freepats-fsbs-dist2/EGuitarFSBS-dist2 bridge 20220911.sfz",
        "freepats-fsbs-dist2",
    ),
    (
        "freepats-percussive-organ",
        "assets/samples/freepats-percussive-organ/PercussiveOrganEmulation-SFZ-20190715/PercussiveOrganEmulation-20190715.sfz",
        "freepats-percussive-organ",
    ),
    ("ganjo", "assets/samples/ganjo/ganjo.sfz", "ganjo"),
    (
        "hungarian-zither",
        "assets/samples/hungarian-zither/Programs/hungarian_zither.sfz",
        "hungarian-zither",
    ),
    (
        "karoryfer-272-merry-orks",
        "assets/samples/karoryfer-272-merry-orks/ork_vocals.sfz",
        "karoryfer-272-merry-orks",
    ),
    (
        "karoryfer-black-and-blue-basses",
        "assets/samples/karoryfer-black-and-blue-basses/Programs/01-darkblack_keysw.sfz",
        "karoryfer-black-and-blue-basses",
    ),
    (
        "karoryfer-cowsynth",
        "assets/samples/karoryfer-cowsynth/cowsynth_baggy.sfz",
        "karoryfer-cowsynth",
    ),
    (
        "karoryfer-emilyguitar",
        "assets/samples/karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz",
        "karoryfer-emilyguitar",
    ),
    (
        "karoryfer-meatbass",
        "assets/samples/karoryfer-meatbass/Meatbass/Programs/01_arco_modwheel.sfz",
        "karoryfer-meatbass",
    ),
    (
        "karoryfer-pastabass",
        "assets/samples/karoryfer-pastabass/linguine.sfz",
        "karoryfer-pastabass",
    ),
    (
        "karoryfer-squidpipes",
        "assets/samples/karoryfer-squidpipes/Programs/01-squidpipes.sfz",
        "karoryfer-squidpipes",
    ),
    (
        "karoryfer-string-cyborgs",
        "assets/samples/karoryfer-string-cyborgs/Programs/Blackheart.sfz",
        "karoryfer-string-cyborgs",
    ),
    (
        "mtg-solo-sax",
        "assets/samples/mtg-solo-sax/MTG Solo Saxophones/MTG Soprano Sax.sfz",
        "mtg-solo-sax",
    ),
    (
        "vcsl",
        "assets/samples/vcsl/Idiophones/Struck Idiophones/Marimba.sfz",
        "vcsl",
    ),
    (
        "virtuosity-drums-basic",
        "assets/samples/virtuosity-drums/Programs/01-basic-kit.sfz",
        "virtuosity-drums",
    ),
    (
        "vsco2ce",
        "assets/samples/vsco2ce/ViolinEnsSusVib.sfz",
        "vsco2ce",
    ),
];

/// 乐器 slug → 该乐器的主 SFZ 路径（库根相对形式）。
#[must_use]
pub fn instrument_sfz_path(slug: &str) -> Option<&'static str> {
    SFZ_INSTRUMENT_TABLE
        .iter()
        .find(|(known, _, _)| *known == slug)
        .map(|(_, sfz, _)| *sfz)
}

/// SFZ 路径（库根相对或绝对均可，先按主 SFZ 后缀匹配，再按目录前缀回退）→ 乐器 slug。
#[must_use]
pub fn slug_for_sfz_path(path: &str) -> Option<&'static str> {
    let normalized = path.replace('\\', "/");
    for (slug, sfz, _) in SFZ_INSTRUMENT_TABLE {
        if normalized.ends_with(sfz) {
            return Some(slug);
        }
    }
    for (slug, _, dir) in SFZ_INSTRUMENT_TABLE {
        let marker = format!("/{dir}/");
        let rel_prefix = format!("{dir}/");
        if normalized.contains(&marker) || normalized.starts_with(&rel_prefix) {
            return Some(slug);
        }
    }
    None
}

/// 用户主目录：Unix 读 `HOME`；Windows 优先读 `USERPROFILE`，其次
pub fn user_home_dir() -> Result<PathBuf, String> {
    let home = non_empty_env("HOME");
    let userprofile = non_empty_env("USERPROFILE");
    let homedrive = non_empty_env("HOMEDRIVE");
    let homopath = non_empty_env("HOMEPATH");
    #[cfg(windows)]
    let platform = HomePlatform::Windows;
    #[cfg(not(windows))]
    let platform = HomePlatform::Unix;
    resolve_home_dir(
        platform,
        home.as_deref(),
        userprofile.as_deref(),
        homedrive.as_deref(),
        homopath.as_deref(),
    )
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// 环境变量读取的纯函数部分：平台裁决与绝对路径校验都在这里，
fn resolve_home_dir(
    platform: HomePlatform,
    home: Option<&str>,
    userprofile: Option<&str>,
    homedrive: Option<&str>,
    homopath: Option<&str>,
) -> Result<PathBuf, String> {
    let candidate = match platform {
        HomePlatform::Unix => home,
        HomePlatform::Windows => userprofile.or(home),
    };
    if let Some(candidate) = candidate {
        let path = PathBuf::from(candidate);
        if !path.is_absolute() {
            return Err(format!(
                "用户主目录必须是绝对路径：`{}` 来自 HOME/USERPROFILE，拒绝退化为当前目录",
                path.display()
            ));
        }
        return Ok(path);
    }
    if platform == HomePlatform::Windows
        && let (Some(drive), Some(path)) = (homedrive, homopath)
    {
        let combined = PathBuf::from(format!("{drive}{path}"));
        if !combined.is_absolute() {
            return Err(format!(
                "用户主目录必须是绝对路径：HOMEDRIVE+HOMEPATH 得到 `{}`，拒绝退化为当前目录",
                combined.display()
            ));
        }
        return Ok(combined);
    }
    Err(
        "无法定位用户主目录：HOME/USERPROFILE 均缺失（Windows 可设 USERPROFILE 或 HOMEDRIVE+HOMEPATH；Unix 可设 HOME），拒绝退化为当前工作目录"
            .to_owned(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum HomePlatform {
    Unix,
    Windows,
}

/// 用户库目录的平台口径（ISS-MX1ZU9N5-0E7A7E）：macOS 保留 Logic 布局；
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // 三平台变体在 cfg 分支与单测中各自使用
enum LibraryPlatform {
    MacOs,
    Linux,
    Windows,
}

fn library_platform() -> LibraryPlatform {
    #[cfg(target_os = "macos")]
    return LibraryPlatform::MacOs;
    #[cfg(target_os = "windows")]
    return LibraryPlatform::Windows;
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    return LibraryPlatform::Linux;
}

/// 按**目标平台**判断路径是否绝对，而非宿主 `Path` 语义。
fn is_absolute_for_platform(platform: LibraryPlatform, value: &str) -> bool {
    match platform {
        LibraryPlatform::MacOs | LibraryPlatform::Linux => value.starts_with('/'),
        LibraryPlatform::Windows => {
            let bytes = value.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
            {
                return true;
            }
            bytes.first() == Some(&b'\\') || bytes.first() == Some(&b'/')
        }
    }
}

/// 纯函数：按平台解析用户库**根**（不读进程环境，三平台判据可直接注入）。
fn resolve_library_root(
    platform: LibraryPlatform,
    home: &Path,
    xdg_data_home: Option<&str>,
    appdata: Option<&str>,
) -> PathBuf {
    match platform {
        LibraryPlatform::MacOs => home.join("Music").join("Audio Music Apps"),
        LibraryPlatform::Linux => {
            let base = xdg_data_home
                .filter(|value| is_absolute_for_platform(LibraryPlatform::Linux, value))
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local").join("share"));
            base.join("yeban")
        }
        LibraryPlatform::Windows => {
            let base = appdata
                .filter(|value| is_absolute_for_platform(LibraryPlatform::Windows, value))
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData").join("Roaming"));
            base.join("yeban")
        }
    }
}

fn user_library_root() -> Result<PathBuf, String> {
    let home = user_home_dir()?;
    let platform = library_platform();
    let xdg = non_empty_env("XDG_DATA_HOME");
    let appdata = non_empty_env("APPDATA");
    Ok(resolve_library_root(
        platform,
        &home,
        xdg.as_deref(),
        appdata.as_deref(),
    ))
}

fn library_subdir(platform: LibraryPlatform, presets: bool) -> &'static str {
    match (platform, presets) {
        (LibraryPlatform::MacOs, true) => "Patches",
        (LibraryPlatform::MacOs, false) => "Project Templates",
        (LibraryPlatform::Linux | LibraryPlatform::Windows, true) => "presets",
        (LibraryPlatform::Linux | LibraryPlatform::Windows, false) => "templates",
    }
}

/// 用户预制库默认位置（ISS-MX1ZU9N5-0E7A7E）：macOS 保留 Logic
pub fn user_preset_library_dir() -> Result<PathBuf, String> {
    Ok(user_library_root()?.join(library_subdir(library_platform(), true)))
}

/// 用户工程模板库默认位置：与 [`user_preset_library_dir`] **同源同规则**
pub fn user_template_library_dir() -> Result<PathBuf, String> {
    Ok(user_library_root()?.join(library_subdir(library_platform(), false)))
}

/// 兼容口径：旧版本在**所有平台**都把用户预制放进 Logic 布局的
pub fn legacy_user_preset_library_dir() -> Result<PathBuf, String> {
    Ok(user_home_dir()?
        .join("Music")
        .join("Audio Music Apps")
        .join("Patches"))
}

/// 用户预制标识 `user:<ulid>` → 工程包内嵌条目名 `presets/user/<ulid>.json`。
#[must_use]
pub fn embedded_entry_name(preset_id: &str) -> Option<String> {
    let ulid = preset_id.strip_prefix("user:")?;
    if ulid.is_empty() || ulid.contains('/') || ulid.contains(':') {
        return None;
    }
    Some(format!("{EMBEDDED_USER_PRESET_PREFIX}{ulid}.json"))
}

/// 内嵌条目名 → 用户预制标识（`presets/user/<ulid>.json` → `user:<ulid>`）。
#[must_use]
pub fn preset_id_from_embedded_entry(name: &str) -> Option<String> {
    let rest = name.strip_prefix(EMBEDDED_USER_PRESET_PREFIX)?;
    let ulid = rest.strip_suffix(".json")?;
    if ulid.is_empty() || ulid.contains('/') {
        return None;
    }
    Some(format!("user:{ulid}"))
}

/// 旁通快照：只存**处理参数**、应用前的**手工设备链**与**采样器绑定**（T-FIX-409），不存采样（设计稿 §2.6）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackPresetSnapshot {
    /// 应用前那条轨的**采样器绑定**（T-FIX-409）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<crate::SamplerBinding>,
    /// 应用前那条轨的手工设备链（非 `Preset: ` 设备；T-FIX-2016152）：整轨预制应用时
    /// 会移除与预制同身份的原链设备，旁通必须凭此把原链放回来，否则旁通会丢设备。
    /// 旧快照缺此字段时读作空（`#[serde(default)]`），旁通行为与此前一致。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<crate::DeviceDefinition>,
    /// 应用前那条轨的通道条设备参数（扁平 `name → value` 对象）。
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub strip: serde_json::Map<String, Value>,
    /// 应用前其余四件的设备参数（按 `saturation` / `reverb` / `convolution` /
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub effects: serde_json::Map<String, Value>,
    /// 应用前的发送边表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<PresetSend>,
    /// 应用前的宏数组。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<MacroParameter>,
    /// 应用前的混音参数（推子/声像/静音/独奏），供旁通时完整恢复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix: Option<PresetMix>,
}

/// 音轨上的预制状态（`track.preset`，设计稿 §2.6）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackPresetState {
    /// 当前预制标识；为空等于无预制。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
    /// 旁通：只旁通处理，不换乐器；`true` = 恢复 `previous` 快照。
    /// ISS-MXSYNBET-283A8D: 始终序列化（含 `false`），使 query_project 可区分旁通状态。
    #[serde(default)]
    pub bypassed: bool,
    /// 默认加载开关；缺省 `true`（绑定乐器有默认系统预制时自动应用）。
    #[serde(default = "default_auto_load", skip_serializing_if = "is_true")]
    pub auto_load: bool,
    /// 最近一次应用前旧值的快照（只保留一份；应用新预制即覆盖）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<TrackPresetSnapshot>,
    /// 最近一次 `apply_preset` 实际应用的分类子集（供 `bypass=false` 原样重放，空 = 全分类）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_categories: Vec<String>,
}

fn default_auto_load() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

impl TrackPresetState {
    /// 校验：标识合法、快照里的宏合法。
    pub fn check(&self) -> Result<(), String> {
        if let Some(id) = &self.preset_id {
            validate_preset_id(id).map_err(|error| error.to_string())?;
        }
        if let Some(previous) = &self.previous {
            for macro_parameter in &previous.macros {
                macro_parameter
                    .validate()
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }
}

/// 把嵌套的 `ChannelStripParams` 形状扁平成 `insert.rs` 认得的设备参数名
#[must_use]
pub fn strip_param_pairs(strip: &Value) -> Vec<(String, f32)> {
    let mut pairs: Vec<(String, f32)> = Vec::new();
    let object = some_or_return!(strip.as_object(), pairs);
    let num = |key: &str, out: &mut Vec<(String, f32)>| {
        if let Some(value) = object.get(key).and_then(Value::as_f64) {
            #[allow(clippy::cast_possible_truncation)]
            out.push((key.to_owned(), value as f32));
        }
    };
    num("input_gain_db", &mut pairs);
    num("output_gain_db", &mut pairs);
    num("width", &mut pairs);
    if let Some(last) = pairs.last_mut()
        && last.0 == "width"
    {
        last.0 = "strip_width".to_owned();
    }
    num("mono_below_hz", &mut pairs);
    num("ms_mid_gain_db", &mut pairs);
    num("ms_mid_freq_hz", &mut pairs);
    for (key, out_key) in [
        ("eq_enabled", "eq_enabled"),
        ("filter_enabled", "filter_enabled"),
        ("compressor_enabled", "compressor_enabled"),
    ] {
        if let Some(flag) = object.get(key).and_then(Value::as_bool) {
            pairs.push((out_key.to_owned(), if flag { 1.0 } else { 0.0 }));
        }
    }
    if let Some(hpf) = object.get("hpf").and_then(Value::as_object)
        && let Some(freq) = hpf.get("freq_hz").and_then(Value::as_f64)
    {
        #[allow(clippy::cast_possible_truncation)]
        pairs.push(("hpf_hz".to_owned(), freq as f32));
    }
    flatten_group(
        object,
        "eq",
        &mut pairs,
        &[
            ("low_gain", "eq_low_gain"),
            ("low_freq", "eq_low_freq"),
            ("mid_gain", "eq_mid_gain"),
            ("mid_freq", "eq_mid_freq"),
            ("mid_q", "eq_mid_q"),
            ("mid2_gain", "eq_mid2_gain"),
            ("mid2_freq", "eq_mid2_freq"),
            ("mid2_q", "eq_mid2_q"),
            ("mid3_gain", "eq_mid3_gain"),
            ("mid3_freq", "eq_mid3_freq"),
            ("mid3_q", "eq_mid3_q"),
            ("mid4_gain", "eq_mid4_gain"),
            ("mid4_freq", "eq_mid4_freq"),
            ("mid4_q", "eq_mid4_q"),
            ("high_gain", "eq_high_gain"),
            ("high_freq", "eq_high_freq"),
            ("low_ms", "eq_low_ms"),
            ("mid_ms", "eq_mid_ms"),
            ("mid2_ms", "eq_mid2_ms"),
            ("mid3_ms", "eq_mid3_ms"),
            ("mid4_ms", "eq_mid4_ms"),
            ("high_ms", "eq_high_ms"),
        ],
    );
    flatten_group(
        object,
        "filter",
        &mut pairs,
        &[
            ("cutoff_hz", "cutoff_hz"),
            ("resonance", "resonance"),
            ("drive", "drive"),
        ],
    );
    flatten_group(
        object,
        "compressor",
        &mut pairs,
        &[
            ("threshold_db", "threshold_db"),
            ("ratio", "ratio"),
            ("knee_db", "knee_db"),
            ("detector_s", "detector_s"),
            ("attack_s", "attack_s"),
            ("release_s", "release_s"),
            ("makeup_db", "makeup_db"),
            ("mix", "comp_mix"),
            ("sidechain_hpf_hz", "sidechain_hpf_hz"),
        ],
    );
    flatten_group(
        object,
        "dyn_eq",
        &mut pairs,
        &[
            ("freq_hz", "deq_freq"),
            ("threshold_db", "deq_threshold_db"),
            ("max_cut_db", "deq_cut_db"),
            ("q", "deq_q"),
            ("ratio", "deq_ratio"),
        ],
    );
    // `upward` is a bool, so it cannot ride `flatten_group` (which reads f64).
    if let Some(upward) = object
        .get("dyn_eq")
        .and_then(Value::as_object)
        .and_then(|sub| sub.get("upward"))
        .and_then(Value::as_bool)
    {
        pairs.push(("deq_upward".to_owned(), if upward { 1.0 } else { 0.0 }));
    }
    pairs
}

fn flatten_group(
    object: &serde_json::Map<String, Value>,
    group: &str,
    pairs: &mut Vec<(String, f32)>,
    fields: &[(&str, &str)],
) {
    let sub = some_or_return!(object.get(group).and_then(Value::as_object));
    // Loud in debug: a numeric field nobody mapped would fall back to the DSP
    // default on preset recall (the silent-zero class T-FIX-2019751 fixes).
    #[cfg(debug_assertions)]
    for (key, value) in sub {
        if value.is_number() && !fields.iter().any(|(field, _)| field == key) {
            debug_assert!(
                false,
                "strip_param_pairs: `{group}.{key}` is numeric but has no mapping; \
                 add it to the group table instead of letting recall reset it"
            );
        }
    }
    for (field, out_key) in fields {
        if let Some(value) = sub.get(*field).and_then(Value::as_f64) {
            #[allow(clippy::cast_possible_truncation)]
            pairs.push(((*out_key).to_owned(), value as f32));
        }
    }
}

/// 把四件其余效果（`saturation` / `reverb` / `convolution` / `delay`）的
#[must_use]
pub fn effect_param_pairs(kind: &str, params: &Value) -> Vec<(String, f32)> {
    let mut pairs: Vec<(String, f32)> = Vec::new();
    let object = some_or_return!(params.as_object(), pairs);
    let prefix = match kind {
        "reverb" => "reverb",
        "convolution" => "conv",
        "delay" => "delay",
        "saturation" => "saturation",
        _ => return pairs,
    };
    for (field, value) in object {
        // delay 开关类键兼容旧布尔形态（T-FIX-2020336），否则 apply 会
        // 静默丢掉 ping_pong/sync 开关、落回 DSP 默认。
        let number = if kind == "delay" {
            delay_value_as_f64(field, value)
        } else {
            value.as_f64()
        };
        if let Some(number) = number {
            #[allow(clippy::cast_possible_truncation)]
            pairs.push((format!("{prefix}_{field}"), number as f32));
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset_json(mix: &str) -> Vec<u8> {
        format!(
            r#"{{"format":1,"id":"user:test-mix","name":"mix","instrument":"internal","instrument_sfz":"","scope":"track","strip":{{}},"aux":{{"legacy":true}},"mix":{mix}}}"#
        )
        .into_bytes()
    }

    /// T-FIX-2017105：旧文件 mix 只有 mute/solo、且带已删的 aux 键，必须兼容解析。
    #[test]
    fn legacy_mix_and_aux_key_still_parse() {
        let preset = Preset::parse(&preset_json(r#"{"mute":true,"solo":false}"#)).unwrap();
        let mix = preset.mix.expect("mix 必须解析");
        assert_eq!(mix.mute, Some(true));
        assert_eq!(mix.solo, Some(false));
        assert_eq!(mix.fader_db, None);
        assert_eq!(mix.pan, None);
    }

    /// T-FIX-2017105：mix 未知键 / 越界值响亮拒绝，不静默丢弃。
    #[test]
    fn mix_unknown_key_and_out_of_range_rejected() {
        assert!(Preset::parse(&preset_json(r#"{"routing_gain":-3.0}"#)).is_err());
        assert!(Preset::parse(&preset_json(r#"{"pan":2.0}"#)).is_err());
        assert!(Preset::parse(&preset_json(r#"{"fader_db":99.0}"#)).is_err());
    }

    /// T-FIX-2019751：通道条 50 个可写标量必须全部扁平化，一个都不能静默落回默认。
    #[test]
    fn strip_param_pairs_covers_all_fifty_scalars() {
        let strip = serde_json::json!({
            "input_gain_db": 1.5,
            "output_gain_db": -2.5,
            "width": 1.25,
            "mono_below_hz": 80.0,
            "ms_mid_gain_db": 3.0,
            "ms_mid_freq_hz": 2400.0,
            "eq_enabled": true,
            "filter_enabled": false,
            "compressor_enabled": true,
            "hpf": { "freq_hz": 30.0 },
            "eq": {
                "low_gain": -1.0, "low_freq": 120.0,
                "mid_gain": 2.0, "mid_freq": 900.0, "mid_q": 1.1,
                "mid2_gain": 1.0, "mid2_freq": 3100.0, "mid2_q": 0.8,
                "mid3_gain": -3.0, "mid3_freq": 640.0, "mid3_q": 3.5,
                "mid4_gain": 4.0, "mid4_freq": 6100.0, "mid4_q": 2.2,
                "high_gain": 0.5, "high_freq": 7200.0,
                "low_ms": 1, "mid_ms": 2, "mid2_ms": 0,
                "mid3_ms": 1, "mid4_ms": 2, "high_ms": 1
            },
            "filter": { "cutoff_hz": 9000.0, "resonance": 0.7, "drive": 1.4 },
            "compressor": {
                "threshold_db": -18.0, "ratio": 3.0, "knee_db": 4.0,
                "detector_s": 0.004, "attack_s": 0.02, "release_s": 0.15,
                "makeup_db": 1.0, "mix": 0.4, "sidechain_hpf_hz": 120.0
            },
            "dyn_eq": {
                "freq_hz": 3000.0, "threshold_db": -20.0, "max_cut_db": -4.0,
                "q": 1.6, "ratio": 2.5, "upward": true
            }
        });
        let pairs = strip_param_pairs(&strip);
        let names: Vec<&str> = pairs.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            pairs.len(),
            50,
            "expected 50 flattened scalars, got {}: {names:?}",
            pairs.len()
        );
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 50, "duplicate names in {names:?}");
        let value_of = |wanted: &str| {
            pairs
                .iter()
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| *value)
                .unwrap_or_else(|| panic!("missing {wanted} in {names:?}"))
        };
        // 值不丢：抽查新补的三类各一项。
        assert!((value_of("comp_mix") - 0.4).abs() < f32::EPSILON);
        assert!((value_of("sidechain_hpf_hz") - 120.0).abs() < f32::EPSILON);
        assert!((value_of("deq_upward") - 1.0).abs() < f32::EPSILON);
        assert!((value_of("eq_mid3_q") - 3.5).abs() < f32::EPSILON);
        assert!((value_of("eq_high_ms") - 1.0).abs() < f32::EPSILON);
        assert!((value_of("eq_mid2_freq") - 3100.0).abs() < f32::EPSILON);
    }

    #[test]
    fn strip_saturation_delay_unknown_keys_rejected_loudly() {
        // 合法 strip / saturation / delay 必须通过
        let good = r#"{
            "format": 1,
            "id": "user:strict-ok",
            "name": "strict-ok",
            "instrument": "internal",
            "instrument_sfz": "",
            "strip": { "input_gain_db": 0.0, "eq_enabled": true, "eq": { "low_gain": 1.5 } },
            "saturation": { "drive": 0.3, "mix": 0.5 },
            "delay": { "time_s": 0.25, "feedback": 0.3, "mix": 0.2 }
        }"#;
        assert!(Preset::parse(good.as_bytes()).is_ok());

        // strip 顶层未知键必须拒绝
        let bad_strip_top = r#"{
            "format": 1, "id": "user:bad-strip", "name": "bad",
            "instrument": "internal", "instrument_sfz": "",
            "strip": { "typo_gain_db": 1.0 }
        }"#;
        assert!(Preset::parse(bad_strip_top.as_bytes()).is_err());

        // strip 嵌套未知键必须拒绝
        let bad_strip_sub = r#"{
            "format": 1, "id": "user:bad-eq", "name": "bad",
            "instrument": "internal", "instrument_sfz": "",
            "strip": { "eq": { "low_boost_db": 3.0 } }
        }"#;
        assert!(Preset::parse(bad_strip_sub.as_bytes()).is_err());

        // saturation 未知键必须拒绝
        let bad_sat = r#"{
            "format": 1, "id": "user:bad-sat", "name": "bad",
            "instrument": "internal", "instrument_sfz": "",
            "strip": {},
            "saturation": { "warmth": 0.8 }
        }"#;
        assert!(Preset::parse(bad_sat.as_bytes()).is_err());

        // delay 未知键必须拒绝
        let bad_delay = r#"{
            "format": 1, "id": "user:bad-delay", "name": "bad",
            "instrument": "internal", "instrument_sfz": "",
            "strip": {},
            "delay": { "regen": 0.4 }
        }"#;
        assert!(Preset::parse(bad_delay.as_bytes()).is_err());
    }

    #[test]
    fn preset_reverb_captures_gate_and_keeps_legacy_eight_keys_valid() {
        let mut engine = serde_json::Map::new();
        for (name, value) in [
            ("reverb_size", 0.45),
            ("reverb_damp", 0.35),
            ("reverb_wet", 0.25),
            ("reverb_predelay_s", 0.012),
            ("reverb_kind", 5.0),
            ("reverb_decay_s", 2.0),
            ("reverb_duck", 0.3),
            ("reverb_gate_s", 0.25),
            ("reverb_shimmer", 0.6),
        ] {
            engine.insert(name.to_owned(), serde_json::json!(value));
        }
        let captured = PresetReverb::from_engine_params(&engine).expect("九键引擎参数必须可收段");
        assert_eq!(captured.reverb_gate_s, Some(0.25));
        let pairs = captured.param_pairs();
        assert_eq!(pairs.len(), 9);
        assert!(
            pairs.iter().any(
                |(name, value)| name == "reverb_gate_s" && (*value - 0.25).abs() < f32::EPSILON
            ),
            "param_pairs 必须保留 reverb_gate_s: {pairs:?}"
        );

        let mut alias = engine.clone();
        alias.remove("reverb_gate_s");
        alias.insert("reverb_gate".to_owned(), serde_json::json!(0.4));
        assert_eq!(
            PresetReverb::from_engine_params(&alias)
                .expect("reverb_gate 别名必须可收段")
                .reverb_gate_s,
            Some(0.4)
        );

        let legacy: PresetReverb = serde_json::from_str(
            r#"{"reverb_size":0.45,"reverb_damp":0.35,"reverb_wet":0.25,"reverb_predelay_s":0.012,"reverb_kind":1,"reverb_decay_s":2.0,"reverb_duck":0.0,"reverb_shimmer":0.0}"#,
        )
        .expect("旧八键预制必须可读");
        assert_eq!(legacy.reverb_gate_s, None);
        let legacy_pairs = legacy.param_pairs();
        assert_eq!(legacy_pairs.len(), 8);
        assert_eq!(
            legacy_pairs
                .iter()
                .filter(|(name, _)| *name == "reverb_gate_s")
                .count(),
            0
        );
    }

    #[test]
    fn preset_name_cap_version_and_dyn_eq_upward_validated() {
        // T-FIX-2020553: 5000-char name and version 999.0.0 must be
        // rejected loudly; dyn_eq.upward bool must validate.
        let long_name = "x".repeat(PRESET_NAME_MAX_CHARS + 1);
        let bad_name = format!(
            r#"{{"format":1,"id":"user:long-name","name":"{long_name}","instrument":"internal","instrument_sfz":"","strip":{{}}}}"#
        );
        assert!(Preset::parse(bad_name.as_bytes()).is_err());
        let bad_version = r#"{
            "format": 1, "id": "user:bad-version", "name": "bad",
            "instrument": "internal", "instrument_sfz": "",
            "version": "999.0.0", "strip": {}
        }"#;
        assert!(Preset::parse(bad_version.as_bytes()).is_err());
        let good = r#"{
            "format": 1, "id": "user:good", "name": "good",
            "instrument": "internal", "instrument_sfz": "",
            "version": "2.0.0",
            "strip": { "dyn_eq": { "freq_hz": 777.0, "max_cut_db": 3.5, "upward": true } }
        }"#;
        assert!(Preset::parse(good.as_bytes()).is_ok());
        let bad_upward = r#"{
            "format": 1, "id": "user:bad-upward", "name": "bad",
            "instrument": "internal", "instrument_sfz": "",
            "strip": { "dyn_eq": { "upward": 1 } }
        }"#;
        assert!(Preset::parse(bad_upward.as_bytes()).is_err());
    }
}
