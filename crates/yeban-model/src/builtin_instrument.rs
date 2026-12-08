//! 内置乐器的**默认音色**：一台可以直接发声的内置乐器设备（T-FIX-654 下移）。
//!
//! 原先只住在 `yeban-app/src/bridge.rs`（`builtin_instrument_device`，缺陷 D-UI-4，
//! ADR-0065）；`yeban-mcp` 的 `propose_section` 也要给新生成的段落音轨装同一台
//! 默认乐器，而 MCP ⛔ 依赖 app（`scripts/gates/check_mcp_dependency_direction.py`）。
//! 取向与 T-FIX-846 同款：共享件**下移到轻量 crate**，app 只剩一个薄转发。
//! 参数表从此**只有这一份**：九个参数的数值、单位与识别键口径都在这里，
//! app / MCP 两边都不再手抄。

use crate::ids::EntityId;
use crate::project::{DeviceDefinition, DeviceKind, ParameterValue};

/// 缺陷 **D-UI-4** 的默认音色：内置乐器（wavetable 多音合成器）的设备名。
pub const BUILTIN_INSTRUMENT_NAME: &str = "内置合成器";

/// 内置乐器的**默认音色**（九个引擎识别键，值取自引擎文档里那份投影示例）。
///
/// 形状的唯一来源 = `crates/yeban-engine/src/synth.rs` 的 `ToneParams` 文档块
/// （它把"设备链里一台音源长什么样"写成九键示例）；参数名必须逐字是引擎认下的键
/// （权威判据 `yeban_engine::synth::is_consumed_instrument_param`）。⚠ **不能**只写
/// `resonance` / `drive`：`DeviceTone::is_source` 只把 `cutoff_hz` 与六个振荡器键算
/// 音源，其余 ⇒ 装上去是一台**哑设备**（工程改了，听不见）。
///
/// 单位只在共享契约里**已有**该键时逐字照抄（`cutoff_hz` = `Hz`，见
/// `yeban-mcp/src/effect_params.rs` 的 `filter` 分组）；契约没有的键（振荡器电平 /
/// 失谐）⛔ 不发明单位字符串。
pub const BUILTIN_INSTRUMENT_PARAMS: [(&str, f32, Option<&str>); 9] = [
    ("cutoff_hz", 1200.0, Some("Hz")),
    ("resonance", 0.2, None),
    ("drive", 0.0, None),
    ("osc1_wave", 1.0, None),
    ("osc2_wave", 4.0, None),
    ("osc1_level", 0.8, None),
    ("osc1_detune_cents", -6.0, None),
    ("osc2_level", 0.5, None),
    ("osc2_detune_cents", 7.0, None),
];

/// `DeviceTone::is_source`（`crates/yeban-engine/src/synth.rs:476`）认下的
/// **音源识别键**：`cutoff_hz` / `cutoff` 与六个振荡器键。
///
/// 只有写了其中至少一个键的设备才是音源；只写包络 / LFO 键的设备仍不构成音源
/// （`ToneParams::bypass`）。这张名单是 `is_source` 那条规则的**名字面**形状 ——
/// 引擎侧是字段级投影、这里是名字级判定，两边的等价性由本模块的判据
/// `source_param_names_cover_builtin_table` 与引擎侧
/// `is_consumed_instrument_param` 共同钉住；MCP ⛔ 依赖引擎，只能读这一份。
/// 名字先 `to_ascii_lowercase` 再比对，与引擎投影同一口径。
pub const SYNTH_SOURCE_PARAM_NAMES: [&str; 8] = [
    "cutoff_hz",
    "cutoff",
    "osc1_wave",
    "osc2_wave",
    "osc1_level",
    "osc1_detune_cents",
    "osc2_level",
    "osc2_detune_cents",
];

/// 引擎合成器路径**真实求值**的参数名（镜像 `yeban-engine::synth` 的
/// `CONSUMED_INSTRUMENT_PARAMS`；引擎侧判据逐条钉住"在名单里 ⇒ 投影必须变"）。
///
/// MCP 的乐器参数警告只认鼓机词表时会把这些键误报成"引擎不认"（T-FIX-654
/// 的默认乐器因此每轨刷 9 条假警告并撑爆回执预算）；警告面读这一份名单跳过。
pub const CONSUMED_SYNTH_PARAM_NAMES: [&str; 24] = [
    "cutoff_hz",
    "cutoff",
    "resonance",
    "res",
    "drive",
    "osc1_wave",
    "osc2_wave",
    "osc1_level",
    "osc1_detune_cents",
    "osc2_level",
    "osc2_detune_cents",
    "attack_s",
    "decay_s",
    "sustain",
    "release_s",
    "lfo_wave",
    "lfo_rate_hz",
    "lfo_depth",
    "lfo_target",
    "filter_env_attack_s",
    "filter_env_decay_s",
    "filter_env_sustain",
    "filter_env_release_s",
    "filter_env_depth",
];

/// 模态乐器（`ModalVoice`）的设备名。
pub const BUILTIN_MODAL_NAME: &str = "模态共振器";

/// 模态乐器的默认参数：`modal_model` 是**识别键**（0 弦 / 1 梁 / 2 膜 / 3 板）。
///
/// 其余 12 个旋钮都用 `yeban-dsp::modal::ModalParams` 的默认值；`modal_excitation`
/// 默认 1（mallet），0 是噪声 burst。
pub const BUILTIN_MODAL_PARAMS: [(&str, f32, Option<&str>); 13] = [
    ("modal_model", 0.0, None),
    ("modal_excitation", 1.0, None),
    ("modal_damping", 0.005, None),
    ("modal_damping_slope", 0.02, None),
    ("modal_stiffness", 0.0005, None),
    ("modal_mix", 0.0, None),
    ("modal_aspect", 1.0, None),
    ("modal_excitation_x", 0.5, None),
    ("modal_excitation_y", 0.5, None),
    ("modal_pickup_x", 0.5, None),
    ("modal_pickup_y", 0.5, None),
    ("modal_coupling", 0.0, None),
    ("modal_coupling_ratio", 1.0, None),
];

/// 模态乐器的音源识别键（只有它能让设备成为模态音源）。
pub const MODAL_SOURCE_PARAM_NAMES: [&str; 1] = ["modal_model"];

/// 模态路径**真实求值**的参数名（镜像 `yeban-engine::synth::CONSUMED_INSTRUMENT_PARAMS`
/// 里的 `modal_*` 段）。
pub const CONSUMED_MODAL_PARAM_NAMES: [&str; 13] = [
    "modal_model",
    "modal_excitation",
    "modal_damping",
    "modal_damping_slope",
    "modal_stiffness",
    "modal_mix",
    "modal_aspect",
    "modal_excitation_x",
    "modal_excitation_y",
    "modal_pickup_x",
    "modal_pickup_y",
    "modal_coupling",
    "modal_coupling_ratio",
];

/// 参数名是否被模态乐器路径求值。
#[must_use]
pub fn is_consumed_modal_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    CONSUMED_MODAL_PARAM_NAMES.contains(&lower.as_str())
}

/// 参数名是不是一台内置乐器（合成器或模态）的音源识别键。
#[must_use]
pub fn is_instrument_source_param(name: &str) -> bool {
    is_synth_source_param(name) || is_modal_source_param(name)
}

/// 参数名是不是模态音源识别键。
#[must_use]
pub fn is_modal_source_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    MODAL_SOURCE_PARAM_NAMES.contains(&lower.as_str())
}

/// 参数名是否被**任一**内置乐器路径求值（合成器 ∪ 模态 ∪ 鼓机由调用方另判）。
#[must_use]
pub fn is_consumed_instrument_param(name: &str) -> bool {
    is_consumed_synth_param(name) || is_consumed_modal_param(name)
}

/// 一台可以直接发声的模态乐器（参数 = [`BUILTIN_MODAL_PARAMS`]）。
#[must_use]
pub fn builtin_modal_device(id: EntityId) -> DeviceDefinition {
    DeviceDefinition {
        id,
        name: BUILTIN_MODAL_NAME.to_owned(),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: BUILTIN_MODAL_PARAMS
            .iter()
            .map(|(name, value, unit)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: unit.map(str::to_owned),
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 参数名是否被引擎合成器路径求值（见 [`CONSUMED_SYNTH_PARAM_NAMES`]）。
#[must_use]
pub fn is_consumed_synth_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    CONSUMED_SYNTH_PARAM_NAMES.contains(&lower.as_str())
}

/// 参数名是不是一台内置乐器的**音源识别键**（见 [`SYNTH_SOURCE_PARAM_NAMES`]）。
#[must_use]
pub fn is_synth_source_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SYNTH_SOURCE_PARAM_NAMES.contains(&lower.as_str())
}

/// 一台**可以直接发声**的内置乐器（参数 = [`BUILTIN_INSTRUMENT_PARAMS`]）。
///
/// `latency_samples` 写 `0`：与 `builtin_effect_device` 同一条纪律 —— 没有公布的
/// 延迟就报零，⛔ 不编一个数字。
#[must_use]
pub fn builtin_instrument_device(id: EntityId) -> DeviceDefinition {
    DeviceDefinition {
        id,
        name: BUILTIN_INSTRUMENT_NAME.to_owned(),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: BUILTIN_INSTRUMENT_PARAMS
            .iter()
            .map(|(name, value, unit)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: unit.map(str::to_owned),
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 这台设备是不是新建 MIDI 轨自带的默认合成器（[`builtin_instrument_device`] 的逐字形状）？
///
/// 判定只认**形状**：种类 `InternalInstrument`、名逐字是 [`BUILTIN_INSTRUMENT_NAME`]、
/// 参数逐项等于 [`BUILTIN_INSTRUMENT_PARAMS`]（名 / 值 / 单位逐项比对）。
/// 身份、延迟、旁通不参与判定 —— 旁通的默认合成器仍然是"没人选过的占位"，
/// 鼓机生成同样可以把它换掉；用户改过名或改过任一参数值 ⇒ 不是默认合成器
/// （用户动过手的东西不得被生成静默替换）。
///
/// 调用方：鼓机生成（app `bridge::drum_gen_ops` 与 MCP
/// `yeban_generate_drum_pattern`，同一配方）—— 目标轨只有默认合成器时，
/// 鼓组必须装上、默认合成器必须移走，否则鼓型音符会经复音合成器出声。
#[must_use]
pub fn is_default_instrument_device(device: &DeviceDefinition) -> bool {
    device.kind == DeviceKind::InternalInstrument
        && device.name == BUILTIN_INSTRUMENT_NAME
        && device.params.len() == BUILTIN_INSTRUMENT_PARAMS.len()
        && device
            .params
            .iter()
            .zip(BUILTIN_INSTRUMENT_PARAMS.iter())
            .all(|(param, (name, value, unit))| {
                param.name == *name && param.value == *value && param.unit.as_deref() == *unit
            })
}

/// 这条轨是不是"只有默认合成器"的新建 MIDI 轨：无采样器绑定，且设备链恰好
/// 一台默认合成器。返回该设备的槽位下标（有且仅一台时恒为 0）。
///
/// 采样器绑定恒算用户音源（[`is_default_instrument_device`] 不覆盖它）；
/// 两台以上设备 ⇒ 不再是"刚建出来的轨"，默认合成器之外的东西可能是用户
/// 的效果 / 乐器，不得按"新建轨"处理。
#[must_use]
pub fn default_synth_slot(track: &crate::project::TrackV3) -> Option<usize> {
    if track.sampler.is_some() || track.devices.len() != 1 {
        return None;
    }
    is_default_instrument_device(&track.devices[0]).then_some(0)
}
