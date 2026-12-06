//! 夜半原生预制（`track.preset`）的数据层：预制文件格式 v1、轨上预制状态、
//! 工厂预制登记（§3 的 6 件）与用户预制库位置。
//!
//! 口径（设计稿 `~/workspace/yeban-preset-design.md`，基线 `b6ddba02`）：
//! 预制是小 JSON 文本，`format = 1`；结构变化升 major，只改调优参数升 minor；
//! 旧版读到 major 更新的预制**响亮拒绝**，不静默降级；单份上限 64 KiB，超了拒绝保存。
//! 系统预制标识 `sys:<乐器 slug>:<预制名>`，用户预制标识 `user:<ulid>`。
//! 用户预制库默认放用户主目录下预制库，抄 Logic：`~/Music/Audio Music Apps/Patches/`。
//! 整轨快照不含 `volume_db` 与 `pan`（§7 已定夺，抄 Logic 官方定义）。
//!
//! 本模块是**纯数据**：不读盘、不解码采样、不进 RT 回调。预制加载成本只是解析
//! JSON 加投影（构造期纯函数），应用时不触发采样解码。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::project::MacroParameter;

/// 预制格式的现行 major 版本。
pub const PRESET_FORMAT_VERSION: u32 = 1;

/// 单份预制上限：64 KiB。超了拒绝保存，响亮报错。
pub const PRESET_MAX_BYTES: usize = 64 * 1024;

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
        /// 被拒绝的标识原文。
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
    /// 整轨快照：动 instrument、strip、effects、sends、aux、mix 六类。
    Track,
    /// 乐器调优：只动 instrument、strip、sends 三类；不动混音、不动路由结构。
    #[default]
    Instrument,
}

/// 发送所用的混响器件：名字与引擎插入器件同源（`freeverb` / `convolution`），
/// 只作记录、不建设备；拼错名字由 serde 的 unknown variant 错误**响亮拒绝**。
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

/// 预制混响段：**键名就是引擎参数名**（`crates/yeban-engine/src/insert.rs` §8.1），
/// 不再靠"短键 + 前缀"二次投影，预制与设备因此共用同一份词表。
///
/// 引擎认的名字：`reverb_size` / `reverb_damp` / `reverb_wet`（`reverb_wet_mix` 是
/// 别名，预制一律写 `reverb_wet`）/ `reverb_predelay_s`。
///
/// ⛔ 不收旧键 `mix` / `width` / `predelay`：`mix` 投影出来是 `reverb_mix`，引擎
/// **刻意不认**（那名字在既有判据里表示"弄不懂的效果器"）；`width` 在单声道插入点
/// 没有作用面，引擎也不认 `reverb_width`。带这些旧键的预制解析即报 `unknown field`，
/// 不静默丢键。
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
}

impl PresetReverb {
    /// 本段的参数名全集（与 JSON 键、引擎参数名同一组字符串）。
    pub const ENGINE_PARAMS: [&'static str; 4] = [
        "reverb_size",
        "reverb_damp",
        "reverb_wet",
        "reverb_predelay_s",
    ];

    /// 投影成引擎参数对（键名原样，不再加前缀）。
    #[must_use]
    pub fn param_pairs(&self) -> Vec<(String, f32)> {
        vec![
            ("reverb_size".to_owned(), self.reverb_size),
            ("reverb_damp".to_owned(), self.reverb_damp),
            ("reverb_wet".to_owned(), self.reverb_wet),
            ("reverb_predelay_s".to_owned(), self.reverb_predelay_s),
        ]
    }

    /// 从轨上 `Preset: Reverb` 设备的引擎参数名反向收段（另存预制的路径）。
    ///
    /// # Errors
    ///
    /// 出现引擎不认的键（含旧键 `reverb_mix` / `reverb_width`）、缺字段、非数。
    pub fn from_engine_params(params: &serde_json::Map<String, Value>) -> Result<Self, String> {
        let mut reverb_size: Option<f32> = None;
        let mut reverb_damp: Option<f32> = None;
        let mut reverb_wet: Option<f32> = None;
        let mut reverb_predelay_s: Option<f32> = None;
        for (name, value) in params {
            let slot = match name.as_str() {
                "reverb_size" => &mut reverb_size,
                "reverb_damp" => &mut reverb_damp,
                "reverb_wet" | "reverb_wet_mix" => &mut reverb_wet,
                "reverb_predelay_s" | "reverb_predelay" => &mut reverb_predelay_s,
                other => {
                    return Err(format!(
                        "混响段含引擎不认的键 `{other}`（只认 {}）",
                        Self::ENGINE_PARAMS.join(" / ")
                    ));
                }
            };
            let Some(number) = value.as_f64() else {
                return Err(format!("混响参数 `{name}` 不是数值"));
            };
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
        })
    }
}

/// 预制卷积混响段：键名就是引擎参数名（`crates/yeban-engine/src/insert.rs` §9.3）。
///
/// ⛔ 不收旧键 `pre_delay_s` / `ir_gain_db`：那是"缺 `conv_` 前缀"的短名，
/// 只留给既有工程数据的别名路径，预制文件一律写 `conv_predelay_s` / `conv_ir_gain_db`。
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
}

impl PresetConvolution {
    /// 本段的参数名全集（含可选键）。
    pub const ENGINE_PARAMS: [&'static str; 5] = [
        "conv_predelay_s",
        "conv_dry",
        "conv_wet",
        "conv_ir_gain_db",
        "conv_ir_decay_s",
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
        pairs
    }

    /// 从轨上 `Preset: Convolution` 设备的引擎参数名反向收段（另存预制的路径）。
    ///
    /// # Errors
    ///
    /// 出现引擎不认的键、缺必填字段、非数。
    pub fn from_engine_params(params: &serde_json::Map<String, Value>) -> Result<Self, String> {
        let mut conv_predelay_s: Option<f32> = None;
        let mut conv_dry: Option<f32> = None;
        let mut conv_wet: Option<f32> = None;
        let mut conv_ir_gain_db: Option<f32> = None;
        let mut conv_ir_decay_s: Option<f32> = None;
        for (name, value) in params {
            let slot = match name.as_str() {
                "conv_predelay_s" | "conv_pre_delay_s" | "conv_predelay" => &mut conv_predelay_s,
                "conv_dry" => &mut conv_dry,
                "conv_wet" | "conv_wet_mix" => &mut conv_wet,
                "conv_ir_gain_db" | "conv_ir_gain" => &mut conv_ir_gain_db,
                "conv_ir_decay_s" | "conv_ir_decay" => &mut conv_ir_decay_s,
                other => {
                    return Err(format!(
                        "卷积段含引擎不认的键 `{other}`（只认 {}）",
                        Self::ENGINE_PARAMS.join(" / ")
                    ));
                }
            };
            let Some(number) = value.as_f64() else {
                return Err(format!("卷积参数 `{name}` 不是数值"));
            };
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
        })
    }
}

/// 预制文件 v1（JSON）。
///
/// `strip` 写完整 `ChannelStripParams` 形状（嵌套对象，与
/// `crates/yeban-dsp/src/channel_strip.rs` 的字段名一致）；其余四件各写完整参数
/// 对象；`sends` 写 `SendToAux` 边表；`aux` / `mix` 只在整轨快照里出现。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    /// 格式版本，现行值 1。
    pub format: u32,
    /// 标识：`sys:<乐器 slug>:<预制名>` 或 `user:<ulid>`。
    pub id: String,
    /// 显示名（可改，标识不变；凭名引用只认标识）。
    pub name: String,
    /// 适用乐器 slug（须与 `assets/samples/manifest.json` 的条目一致）。
    pub instrument: String,
    /// 乐器 SFZ 路径（库根相对形式，复用 `setTrackSampler` 的改写规则）。
    pub instrument_sfz: String,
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
    /// 未知键解析即报错（见 [`PresetReverb`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb: Option<PresetReverb>,
    /// 卷积混响参数（完整对象；无则 `None`）。字段名与引擎 `conv_*` 同源，
    /// 未知键解析即报错（见 [`PresetConvolution`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convolution: Option<PresetConvolution>,
    /// 延迟参数（完整对象；无则 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<Value>,
    /// 发送边表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<PresetSend>,
    /// Aux 定义（只在整轨快照里出现）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aux: Option<Value>,
    /// 混音（`mute` / `solo` / 路由增益；只在整轨快照里出现；**不含
    /// `volume_db` 与 `pan`**，见 §7 已定夺）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix: Option<Value>,
    /// 宏数组（绑定到通道条或发送参数）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<MacroParameter>,
    /// 乐器初始 CC（控制器号 → 值，键与值均须在 MIDI CC 域 `0..=127` 内）：
    /// 应用本预制时并入该乐器的 CC 种子表（与文件 `<control> set_ccN` 同一张
    /// 表，用户值覆盖文件值），与 `yeban_load_sfz` 的 `initialCc` 参数同语义、
    /// 共用同一份域校验（[`validate_initial_cc`]）与合并实现
    /// （`yeban_sfz::instrument::merged_cc_defaults`）。空表 = 不播种用户值，
    /// 序列化时整段省略 ⇒ 旧预制文件与不带本段的预制逐字不变（不升 format）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cc: BTreeMap<u8, u8>,
    /// 整轨快照捕获的**非预制设备链**（EQ、压缩器等手工插入的设备），按原
    /// 顺序保存；空表时整段省略 ⇒ 不含这类设备的预制（含全部工厂预制）
    /// 序列化字节逐字不变（不升 format，与 `cc` / `sends` 同一口径）。
    ///
    /// 只在 `scope: track` 且轨上确有非 `Preset:` 前缀设备时写入。应用时按
    /// `(预制, 目标轨, 序号)` 重新派生确定性设备身份，并先拆掉上一次留下的
    /// 捕获链，因此同一份预制应用到任意轨都不会撞设备 id。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<crate::DeviceDefinition>,
}

/// 一份「用户初始 CC」的域校验（控制器号与值均须落在 MIDI CC 域 `0..=127`）。
///
/// 这是初始 CC 的**唯一**域校验实现：[`Preset::validate`] 调它，
/// `yeban_load_sfz.initialCc` 的解析层（MCP 形状层先挡住装不进 `u8` 的
/// 键/值）也调它。越界 ⇒ 响亮拒绝（⛔ 不钳位），与 `MidiCc` 自动化写入口
/// 的模型层口径一致（形状层管「装不装得进」，模型层管「在不在域内」）。
///
/// # Errors
///
/// 任一控制器号或值 `> 127` ⇒ [`PresetError::InvalidField`]（`field = "cc"`）。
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
    ///
    /// # Errors
    ///
    /// 超限、非法 JSON、缺 `format`、major 更新、标识非法、必填字段非法。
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
    ///
    /// # Errors
    ///
    /// 标识非法、必填字段非法。
    pub fn validate(&self) -> Result<(), PresetError> {
        validate_preset_id(&self.id)?;
        if self.name.trim().is_empty() {
            return Err(PresetError::InvalidField {
                field: "name",
                detail: "名不得为空".to_owned(),
            });
        }
        if self.instrument.trim().is_empty() {
            return Err(PresetError::InvalidField {
                field: "instrument",
                detail: "适用乐器不得为空".to_owned(),
            });
        }
        // ⭐ T-FIX-390/414：整轨快照可以没有采样器 —— 内置合成器轨、音频轨、
        // 绑了非工厂登记文件的轨都记 `instrument = "internal"`、`instrument_sfz`
        // 为空，应用时不重绑采样器。`validate` 必须承认这一档，否则保存腿
        // 不校验、读取腿（`Preset::parse`）校验 ⇒ 存下来的预制**列不出、应用不了**。
        if self.instrument_sfz.trim().is_empty()
            && !(self.scope == PresetScope::Track && self.instrument == "internal")
        {
            return Err(PresetError::InvalidField {
                field: "instrument_sfz",
                detail: "乐器 SFZ 路径不得为空".to_owned(),
            });
        }
        validate_initial_cc(&self.cc)?;
        if !self.strip.is_object() {
            return Err(PresetError::InvalidField {
                field: "strip",
                detail: "通道条必须是对象（完整 ChannelStripParams）".to_owned(),
            });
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
        // 四件里的两件（混响 / 卷积）已是结构体：键集合由 `deny_unknown_fields`
        // 把住，这里再兜"非有限值"一条，保证落到 `preset_device` 前是干净的数。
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
        Ok(())
    }

    /// 是否系统预制（`sys:` 开头）。
    #[must_use]
    pub fn is_system(&self) -> bool {
        self.id.starts_with("sys:")
    }
}

/// 校验预制标识：`sys:<slug>:<name>` 或 `user:<ulid>`。
///
/// # Errors
///
/// 标识非法。
pub fn validate_preset_id(id: &str) -> Result<(), PresetError> {
    let ok = if let Some(rest) = id.strip_prefix("sys:") {
        let mut parts = rest.split(':');
        let slug = parts.next().unwrap_or_default();
        let name = parts.next().unwrap_or_default();
        !slug.is_empty() && !name.is_empty() && parts.next().is_none()
    } else if let Some(rest) = id.strip_prefix("user:") {
        !rest.is_empty() && !rest.contains(':') && !rest.contains('/')
    } else {
        false
    };
    if ok {
        Ok(())
    } else {
        Err(PresetError::InvalidId { id: id.to_owned() })
    }
}

/// 首批 6 件工厂预制的标识（设计稿 §3，全部是单乐器 SFZ，数值草案待耳验）。
pub const FACTORY_PRESET_IDS: [&str; 6] = [
    "sys:salamander-grand:piano-warm-room",
    "sys:karoryfer-bigcat-cello:cello-warm-hall",
    "sys:freepats-spanish-classical-guitar:guitar-warm-room",
    "sys:ixox-flute:flute-airy-hall",
    "sys:karoryfer-bear-sax:sax-warm-room",
    "sys:karoryfer-big-rusty-drums:drums-punchy-room",
];

/// 某标识是不是首批工厂预制之一。
#[must_use]
pub fn is_factory_preset(id: &str) -> bool {
    FACTORY_PRESET_IDS.contains(&id)
}

/// 乐器 slug → 该乐器的默认系统预制标识（每乐器至多一个默认标记）。
#[must_use]
pub fn default_preset_id_for_instrument(slug: &str) -> Option<&'static str> {
    match slug {
        "salamander-grand" => Some("sys:salamander-grand:piano-warm-room"),
        "karoryfer-bigcat-cello" => Some("sys:karoryfer-bigcat-cello:cello-warm-hall"),
        "freepats-spanish-classical-guitar" => {
            Some("sys:freepats-spanish-classical-guitar:guitar-warm-room")
        }
        "ixox-flute" => Some("sys:ixox-flute:flute-airy-hall"),
        "karoryfer-bear-sax" => Some("sys:karoryfer-bear-sax:sax-warm-room"),
        "karoryfer-big-rusty-drums" => Some("sys:karoryfer-big-rusty-drums:drums-punchy-room"),
        _ => None,
    }
}

/// 乐器 slug → 该乐器的 SFZ 路径（库根相对形式，按
/// `assets/samples/manifest.json` 的实际条目解析；`relative_root` + `sfz`）。
#[must_use]
pub fn instrument_sfz_path(slug: &str) -> Option<&'static str> {
    match slug {
        "salamander-grand" => Some("assets/samples/salamander-grand/Salamander Grand Piano V3.sfz"),
        "karoryfer-bigcat-cello" => {
            Some("assets/samples/karoryfer-bigcat-cello/Programs/01- Bowed (velocity layer).sfz")
        }
        "freepats-spanish-classical-guitar" => Some(
            "assets/samples/freepats-spanish-classical-guitar/SpanishClassicalGuitar-20190618.sfz",
        ),
        "ixox-flute" => Some("assets/samples/ixox-flute/Ixox Flute.sfz"),
        "karoryfer-bear-sax" => Some("assets/samples/karoryfer-bear-sax/Programs/1-solo-mono.sfz"),
        "karoryfer-big-rusty-drums" => {
            Some("assets/samples/karoryfer-big-rusty-drums/Programs/01-full.sfz")
        }
        _ => None,
    }
}

/// SFZ 路径（库根相对或绝对均可，按后缀匹配）→ 乐器 slug。
#[must_use]
pub fn slug_for_sfz_path(path: &str) -> Option<&'static str> {
    for slug in [
        "salamander-grand",
        "karoryfer-bigcat-cello",
        "freepats-spanish-classical-guitar",
        "ixox-flute",
        "karoryfer-bear-sax",
        "karoryfer-big-rusty-drums",
    ] {
        if let Some(sfz) = instrument_sfz_path(slug)
            && path.ends_with(sfz)
        {
            return Some(slug);
        }
    }
    None
}

/// 用户主目录：Unix 读 `HOME`；Windows 优先读 `USERPROFILE`，其次
/// `HOME`（兼容 Git Bash/MSYS），再其次 `HOMEDRIVE` + `HOMEPATH`。
///
/// 两边都没有可用的绝对路径 ⇒ 响亮拒绝，⛔ 不用空字符串退化成相对当前目录
/// （否则模板/预制会悄悄落到 cwd，用户找不到）。
///
/// # Errors
///
/// 未设置主目录，或设置的值不是绝对路径（消息给用户看）。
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
/// 测试可注入变量而不触碰进程环境。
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
/// Linux 走 XDG 数据目录；Windows 走平台惯例（APPDATA）。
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
///
/// `resolve_library_root` 接收的是模拟平台的路径（单测注入、跨平台工程）：
/// 宿主 `Path::is_absolute()` 按编译宿主的规则判断 —— Windows 宿主上
/// `/mnt/xdg` 没有盘符、`is_absolute()` 为假，于是 Linux 分支的绝对 XDG
/// 被误拒并回落默认路径（CI run 47652310816 windows 腿红，见
/// `library_root_is_platform_specific`）。
///
/// 目标平台规则：Linux/macOS 看前导 `/`；Windows 看盘符（`C:\…` 或
/// `C:/…`）、UNC（`\\server\share\…`）与根目录形态（`/…` 或 `\…`）。
/// 根目录形态也算绝对：它有根、永不退化为当前目录，符合本函数「只采信
/// 绝对路径、拒绝相对路径」的安全意图；测试的模拟 APPDATA 用前导斜杠书写，
/// 任一宿主上都应被采信。盘符相对写法（`C:foo`）、裸盘符（`C:`）、相对
/// 路径与空串一律拒绝。
fn is_absolute_for_platform(platform: LibraryPlatform, value: &str) -> bool {
    match platform {
        LibraryPlatform::MacOs | LibraryPlatform::Linux => value.starts_with('/'),
        LibraryPlatform::Windows => {
            let bytes = value.as_bytes();
            // 盘符绝对路径：`C:\…` 或 `C:/…`；`C:foo` 是盘符相对写法，不算。
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
            {
                return true;
            }
            // UNC（`\\server\share\…` 或 `//server/share/…`）与根目录形态
            // （`/…` 或 `\…`）：首字符是斜杠即有根。
            bytes.first() == Some(&b'\\') || bytes.first() == Some(&b'/')
        }
    }
}

/// 纯函数：按平台解析用户库**根**（不读进程环境，三平台判据可直接注入）。
/// XDG_DATA_HOME / APPDATA 只有绝对路径才采信，否则回落到主目录下的规范位置。
/// 绝对性按目标平台规则判断（见 [`is_absolute_for_platform`]），不用宿主
/// `Path::is_absolute()` —— 宿主语义会把模拟平台的绝对路径误判为相对。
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
/// `~/Music/Audio Music Apps/Patches/`；Linux 用 XDG（缺省
/// `~/.local/share/yeban/presets`）；Windows 用 `%APPDATA%/yeban/presets`。
///
/// # Errors
///
/// 主目录不可解析（见 [`user_home_dir`]）。
pub fn user_preset_library_dir() -> Result<PathBuf, String> {
    Ok(user_library_root()?.join(library_subdir(library_platform(), true)))
}

/// 用户工程模板库默认位置：与 [`user_preset_library_dir`] **同源同规则**
/// （macOS 的 `Project Templates`，Linux/Windows 的 `templates`）。
///
/// 模板不是新格式：存进这个目录的 `.yeban` 工程文件就是模板；目录内部按
/// 「曲风 / 子曲风 / 模板名」三级组织（Wang 2026-11-17 定案）。目录的创建与
/// 扫描住在 `yeban-app::templates`，本函数只给**位置**（与预制库同一条
/// 主目录口径，见 [`user_home_dir`]）。
///
/// # Errors
///
/// 主目录不可解析（见 [`user_home_dir`]）。
pub fn user_template_library_dir() -> Result<PathBuf, String> {
    Ok(user_library_root()?.join(library_subdir(library_platform(), false)))
}

/// 兼容口径：旧版本在**所有平台**都把用户预制放进 Logic 布局的
/// `~/Music/Audio Music Apps/Patches/`。升级后仍须能列出这些旧预制
/// （双读，见 `yeban_mcp::domain::preset::user_library_presets`），⛔ 不得静默消失。
///
/// # Errors
///
/// 主目录不可解析（见 [`user_home_dir`]）。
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

/// 旁通快照：只存**处理参数**与应用前的**采样器绑定**（T-FIX-409），不存采样（设计稿 §2.6）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackPresetSnapshot {
    /// 应用前那条轨的**采样器绑定**（T-FIX-409）。
    ///
    /// 旁通要真的回到"应用前"，就必须连乐器一起回。`None` = 应用前没绑采样器
    /// （内置合成器 / 音频轨），旁通时据此把绑定清掉；`skip_serializing_if` 让
    /// 旧工程与"没有绑定"的快照逐字节不变。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<crate::SamplerBinding>,
    /// 应用前那条轨的通道条设备参数（扁平 `name → value` 对象）。
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub strip: serde_json::Map<String, Value>,
    /// 应用前其余四件的设备参数（按 `saturation` / `reverb` / `convolution` /
    /// `delay` 分组，各为扁平对象；无则空对象）。
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub effects: serde_json::Map<String, Value>,
    /// 应用前的发送边表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<PresetSend>,
    /// 应用前的宏数组。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<MacroParameter>,
}

/// 音轨上的预制状态（`track.preset`，设计稿 §2.6）。
///
/// 字段为 `None` 时不落盘，旧工程逐字节不变（与 `sampler` 字段同一口径）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackPresetState {
    /// 当前预制标识；为空等于无预制。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
    /// 旁通：只旁通处理，不换乐器；`true` = 恢复 `previous` 快照。
    #[serde(default, skip_serializing_if = "is_false")]
    pub bypassed: bool,
    /// 默认加载开关；缺省 `true`（绑定乐器有默认系统预制时自动应用）。
    #[serde(default = "default_auto_load", skip_serializing_if = "is_true")]
    pub auto_load: bool,
    /// 最近一次应用前旧值的快照（只保留一份；应用新预制即覆盖）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<TrackPresetSnapshot>,
}

fn default_auto_load() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

impl TrackPresetState {
    /// 校验：标识合法、快照里的宏合法。
    ///
    /// # Errors
    ///
    /// 标识非法或宏非法 → 对应模型错误由调用方映射（本函数只返回描述串，
    /// 模型 `validate()` 的错误类型不新增变体）。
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
/// （`eq_low_gain`、`cutoff_hz`、`threshold_db`、`strip_width` 等）。
/// 只认数值；开关写成 `1.0` / `0.0`。未知键静默跳过（预制文件里的扩展字段
/// 不得让投影失败）。
#[must_use]
pub fn strip_param_pairs(strip: &Value) -> Vec<(String, f32)> {
    let mut pairs: Vec<(String, f32)> = Vec::new();
    let Some(object) = strip.as_object() else {
        return pairs;
    };
    let num = |key: &str, out: &mut Vec<(String, f32)>| {
        if let Some(value) = object.get(key).and_then(Value::as_f64) {
            #[allow(clippy::cast_possible_truncation)]
            out.push((key.to_owned(), value as f32));
        }
    };
    num("input_gain_db", &mut pairs);
    num("output_gain_db", &mut pairs);
    num("width", &mut pairs);
    // `width` 在 insert.rs 里认的名字是 `strip_width`，不是 `width`。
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
            ("high_gain", "eq_high_gain"),
            ("high_freq", "eq_high_freq"),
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
    pairs
}

fn flatten_group(
    object: &serde_json::Map<String, Value>,
    group: &str,
    pairs: &mut Vec<(String, f32)>,
    fields: &[(&str, &str)],
) {
    let Some(sub) = object.get(group).and_then(Value::as_object) else {
        return;
    };
    for (field, out_key) in fields {
        if let Some(value) = sub.get(*field).and_then(Value::as_f64) {
            #[allow(clippy::cast_possible_truncation)]
            pairs.push(((*out_key).to_owned(), value as f32));
        }
    }
}

/// 把四件其余效果（`saturation` / `reverb` / `convolution` / `delay`）的
/// 参数对象扁平成设备参数名：`reverb.size` → `reverb_size` 等（与
/// `insert.rs` §8/§9 登记的名字一致；饱和与延迟沿用同一 `组_字段` 拼法，
/// 未登记的名字由引擎侧忽略，不静默改声）。
#[must_use]
pub fn effect_param_pairs(kind: &str, params: &Value) -> Vec<(String, f32)> {
    let mut pairs: Vec<(String, f32)> = Vec::new();
    let Some(object) = params.as_object() else {
        return pairs;
    };
    let prefix = match kind {
        "reverb" => "reverb",
        "convolution" => "conv",
        "delay" => "delay",
        "saturation" => "sat",
        _ => return pairs,
    };
    for (field, value) in object {
        if let Some(number) = value.as_f64() {
            #[allow(clippy::cast_possible_truncation)]
            pairs.push((format!("{prefix}_{field}"), number as f32));
        }
    }
    pairs
}

#[cfg(test)]
mod home_dir_tests {
    use std::path::Path;

    use super::{
        HomePlatform, LibraryPlatform, is_absolute_for_platform, library_subdir, resolve_home_dir,
        resolve_library_root,
    };

    /// 三平台用户库根判据（ISS-MX1ZU9N5-0E7A7E）：cfg 分支逐个断言。
    #[test]
    fn library_root_is_platform_specific() {
        let home = Path::new("/home/tester");
        assert_eq!(
            resolve_library_root(LibraryPlatform::MacOs, home, None, None),
            Path::new("/home/tester/Music/Audio Music Apps")
        );
        assert_eq!(
            resolve_library_root(LibraryPlatform::Linux, home, None, None),
            Path::new("/home/tester/.local/share/yeban")
        );
        assert_eq!(
            resolve_library_root(LibraryPlatform::Linux, home, Some("/mnt/xdg"), None),
            Path::new("/mnt/xdg/yeban")
        );
        // 非绝对 XDG/APPDATA 不采信，拒绝退化为相对路径。
        assert_eq!(
            resolve_library_root(LibraryPlatform::Linux, home, Some("relative"), None),
            Path::new("/home/tester/.local/share/yeban")
        );
        assert_eq!(
            resolve_library_root(LibraryPlatform::Windows, home, None, None),
            Path::new("/home/tester/AppData/Roaming/yeban")
        );
        assert_eq!(
            resolve_library_root(
                LibraryPlatform::Windows,
                home,
                None,
                Some("/custom/appdata")
            ),
            Path::new("/custom/appdata/yeban")
        );
    }

    /// 目标平台绝对性判据（T-FIX-2012379）：与宿主无关，Windows 规则在
    /// Linux 宿主上也可直接执行验证。
    #[test]
    fn platform_absoluteness_follows_target_rules() {
        // Linux/macOS：前导 `/` 即绝对；盘符写法不是 Linux 绝对路径。
        assert!(is_absolute_for_platform(LibraryPlatform::Linux, "/mnt/xdg"));
        assert!(is_absolute_for_platform(LibraryPlatform::Linux, "/"));
        assert!(!is_absolute_for_platform(
            LibraryPlatform::Linux,
            "relative"
        ));
        assert!(!is_absolute_for_platform(LibraryPlatform::Linux, ""));
        assert!(!is_absolute_for_platform(LibraryPlatform::Linux, r"C:\x"));
        assert!(is_absolute_for_platform(LibraryPlatform::MacOs, "/Users/x"));
        assert!(!is_absolute_for_platform(
            LibraryPlatform::MacOs,
            "relative"
        ));
        // Windows：盘符、UNC、根目录形态都算绝对；盘符相对与相对路径不算。
        assert!(is_absolute_for_platform(
            LibraryPlatform::Windows,
            r"C:\Users\Test\AppData\Roaming"
        ));
        assert!(is_absolute_for_platform(
            LibraryPlatform::Windows,
            "C:/Users/Test"
        ));
        assert!(is_absolute_for_platform(
            LibraryPlatform::Windows,
            r"\\server\share\yeban"
        ));
        assert!(is_absolute_for_platform(
            LibraryPlatform::Windows,
            "//server/share/yeban"
        ));
        // 测试模拟值用前导斜杠书写：Windows 宿主上 `Path::is_absolute()`
        // 会误判为假，目标平台规则下必须采信。
        assert!(is_absolute_for_platform(
            LibraryPlatform::Windows,
            "/custom/appdata"
        ));
        assert!(is_absolute_for_platform(
            LibraryPlatform::Windows,
            r"\custom\appdata"
        ));
        assert!(!is_absolute_for_platform(
            LibraryPlatform::Windows,
            "relative"
        ));
        assert!(!is_absolute_for_platform(LibraryPlatform::Windows, "C:foo"));
        assert!(!is_absolute_for_platform(LibraryPlatform::Windows, "C:"));
        assert!(!is_absolute_for_platform(LibraryPlatform::Windows, ""));
    }

    /// 预制/模板子目录按平台分流，且与库根同源。
    #[test]
    fn library_subdirs_follow_platform() {
        assert_eq!(library_subdir(LibraryPlatform::MacOs, true), "Patches");
        assert_eq!(
            library_subdir(LibraryPlatform::MacOs, false),
            "Project Templates"
        );
        assert_eq!(library_subdir(LibraryPlatform::Linux, true), "presets");
        assert_eq!(library_subdir(LibraryPlatform::Linux, false), "templates");
        assert_eq!(library_subdir(LibraryPlatform::Windows, true), "presets");
        assert_eq!(library_subdir(LibraryPlatform::Windows, false), "templates");
    }
    use std::path::PathBuf;

    #[cfg(windows)]
    #[test]
    fn windows_uses_userprofile_when_home_is_missing() {
        let resolved = resolve_home_dir(
            HomePlatform::Windows,
            None,
            Some(r"C:\Users\Test"),
            Some("D:"),
            Some(r"\Backup"),
        )
        .expect("USERPROFILE 应优先于 HOMEDRIVE+HOMEPATH");
        assert_eq!(resolved, PathBuf::from(r"C:\Users\Test"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_falls_back_to_drive_and_path() {
        let resolved = resolve_home_dir(
            HomePlatform::Windows,
            None,
            None,
            Some("D:"),
            Some(r"\Users\Test"),
        )
        .expect("HOMEDRIVE+HOMEPATH 应作为第二回退");
        assert_eq!(resolved, PathBuf::from(r"D:\Users\Test"));
    }

    #[test]
    fn windows_without_home_is_loud() {
        let error = resolve_home_dir(HomePlatform::Windows, None, None, None, None)
            .expect_err("HOME/USERPROFILE 均缺失必须响亮拒绝");
        assert!(
            error.contains("HOME/USERPROFILE"),
            "错误须点名缺失变量: {error}"
        );
        assert!(error.contains("拒绝退化为当前工作目录"));
    }

    #[cfg(unix)]
    #[test]
    fn unix_uses_home_and_rejects_relative_path() {
        assert_eq!(
            resolve_home_dir(HomePlatform::Unix, Some("/home/test"), None, None, None)
                .expect("Unix HOME"),
            PathBuf::from("/home/test")
        );
        let error = resolve_home_dir(HomePlatform::Unix, Some("relative/home"), None, None, None)
            .expect_err("相对路径必须拒绝");
        assert!(error.contains("绝对路径"));
    }
}
