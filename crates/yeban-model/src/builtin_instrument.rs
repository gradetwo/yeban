//! 内置乐器的**默认音色**：一台可以直接发声的内置乐器设备（T-FIX-654 下移）。

use crate::ids::EntityId;
use crate::project::{DeviceDefinition, DeviceKind, ParameterValue};

/// 缺陷 **D-UI-4** 的默认音色：内置乐器（wavetable 多音合成器）的设备名。
pub const BUILTIN_INSTRUMENT_NAME: &str = "内置合成器";

/// 内置乐器的**默认音色**（九个引擎识别键，值取自引擎文档里那份投影示例）。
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
pub const SYNTH_SOURCE_PARAM_NAMES: [&str; 9] = [
    "cutoff_hz",
    "cutoff",
    "osc1_wave",
    "osc2_wave",
    "osc1_level",
    "osc1_detune_cents",
    "osc2_level",
    "osc2_detune_cents",
    "synth_preset",
];

/// 引擎合成器路径**真实求值**的参数名（镜像 `yeban-engine::synth` 的
pub const CONSUMED_SYNTH_PARAM_NAMES: [&str; 37] = [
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
    "glide_s",
    "portamento_s",
    "fm_amount",
    "fm_ratio",
    "vel_to_cutoff",
    "key_track",
    "synth_preset",
    "synth_morph_target",
    "synth_morph",
    "timbre_brightness",
    "timbre_warmth",
    "timbre_punch",
    "timbre_motion",
];

/// 模态乐器（`ModalVoice`）的设备名。
pub const BUILTIN_MODAL_NAME: &str = "模态共振器";

/// 模态乐器的默认参数：`modal_model` 是**识别键**（0 弦 / 1 梁 / 2 膜 / 3 板）。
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
pub const MODAL_SOURCE_PARAM_NAMES: [&str; 2] = ["modal_model", "modal_preset"];

/// 模态路径**真实求值**的参数名（镜像 `yeban-engine::synth::CONSUMED_INSTRUMENT_PARAMS`
pub const CONSUMED_MODAL_PARAM_NAMES: [&str; 20] = [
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
    "modal_preset",
    "modal_morph_target",
    "modal_morph",
    "timbre_brightness",
    "timbre_warmth",
    "timbre_hardness",
    "timbre_decay",
];

/// 参数名是否被模态乐器路径求值。
#[must_use]
pub fn is_consumed_modal_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    CONSUMED_MODAL_PARAM_NAMES.contains(&lower.as_str())
}

/// 民族拉弦/竹管乐器（`FolkVoice`）的设备名。
pub const BUILTIN_FOLK_NAME: &str = "民族拉弦/竹管";

/// 民族拉弦/竹管乐器的音源识别键。
pub const FOLK_SOURCE_PARAM_NAMES: [&str; 1] = ["folk_preset"];

/// 民族拉弦/竹管路径**真实求值**的参数名（镜像 `yeban-engine::synth::CONSUMED_INSTRUMENT_PARAMS`）。
pub const CONSUMED_FOLK_PARAM_NAMES: [&str; 7] = [
    "folk_preset",
    "folk_morph_target",
    "folk_morph",
    "folk_brightness",
    "folk_warmth",
    "folk_expressiveness",
    "folk_air_rosin",
];

/// 参数名是不是民族拉弦/竹管音源识别键。
#[must_use]
pub fn is_folk_source_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    FOLK_SOURCE_PARAM_NAMES.contains(&lower.as_str())
}

/// 参数名是否被民族拉弦/竹管路径求值。
#[must_use]
pub fn is_consumed_folk_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    CONSUMED_FOLK_PARAM_NAMES.contains(&lower.as_str())
}

/// 参数名是不是一台内置乐器（合成器、模态或民族拉弦/竹管）的音源识别键。
#[must_use]
pub fn is_instrument_source_param(name: &str) -> bool {
    is_synth_source_param(name) || is_modal_source_param(name) || is_folk_source_param(name)
}

/// 参数名是不是模态音源识别键。
#[must_use]
pub fn is_modal_source_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    MODAL_SOURCE_PARAM_NAMES.contains(&lower.as_str())
}

/// 参数名是否被**任一**内置乐器路径求值（合成器 ∪ 模态 ∪ 民族拉弦/竹管；鼓机由调用方另判）。
#[must_use]
pub fn is_consumed_instrument_param(name: &str) -> bool {
    is_consumed_synth_param(name) || is_consumed_modal_param(name) || is_consumed_folk_param(name)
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
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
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
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

/// 这台设备是不是新建 MIDI 轨自带的默认合成器（[`builtin_instrument_device`] 的逐字形状）？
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
#[must_use]
pub fn default_synth_slot(track: &crate::project::TrackV3) -> Option<usize> {
    if track.sampler.is_some() || track.devices.len() != 1 {
        return None;
    }
    is_default_instrument_device(&track.devices[0]).then_some(0)
}

/// 8 套内置物理建模参数律乐器名称（与 `yeban_dsp::timbre_law::MODAL_TIMBRE_LIBRARY` 下标严格对齐）。
pub const MODAL_PRESET_NAMES: [&str; 8] = [
    "concert_grand",
    "nylon_guitar",
    "guzheng_silk",
    "rosewood_marimba",
    "rhodes_tine",
    "chamber_cello",
    "bronze_bell",
    "concert_timpani",
];

/// 39 套内置民族乐器参数律名称（与 `yeban_dsp::folk_law::FOLK_TIMBRE_LIBRARY` 下标严格对齐）。
pub const FOLK_PRESET_NAMES: [&str; 39] = [
    "erhu_concert",
    "morin_khuur",
    "dizi_qudi",
    "xiao_bamboo",
    "taoxun_vessel",
    "guqin_silk",
    "pipa_lute",
    "suona_shawm",
    "zhongruan_lute",
    "sanxian_lute",
    "miao_datongxiao",
    "lusheng_reedpipe",
    "hulusi_gourd",
    "bawu_reedpipe",
    "bianzhong_bell",
    "bianqing_chime",
    "guzheng_silk",
    "tang_quxiang_pipa",
    "tang_wuxian_pipa",
    "tang_hengdi",
    "tang_paiban",
    "tang_geban",
    "tang_se",
    "tang_konghou",
    "tang_bili",
    "tang_qiangdi",
    "tang_sheng",
    "tang_fangxiang",
    "tang_jiegu",
    "tang_zheng",
    "tang_ruanxian",
    "tang_paixiao",
    "tang_dongxiao",
    "tang_tongbo",
    "tang_maoyuangu",
    "tang_dutangu",
    "tang_dalagu",
    "tang_jilougu",
    "tang_bei",
];

/// 8 套内置合成器音色基因组名称（与 `yeban_dsp::timbre_law::SYNTH_GENOME_LIBRARY` 下标严格对齐）。
pub const SYNTH_PRESET_NAMES: [&str; 8] = [
    "warm_analog_brass",
    "glass_fm_pluck",
    "velvet_sub_bass",
    "cinematic_choir_pad",
    "neo_soul_keys",
    "liquid_acid_lead",
    "dream_tape_arp",
    "crystal_shimmer_pad",
];

/// 构造一台加载内置 72 字节物理建模参数律（含 4 宏与 Morph 旋钮）的乐器设备。
#[must_use]
pub fn builtin_modal_law_device(id: EntityId, preset_index: usize) -> DeviceDefinition {
    let idx = preset_index.min(MODAL_PRESET_NAMES.len() - 1);
    let params = [
        ("modal_preset", idx as f32),
        ("modal_morph_target", idx as f32),
        ("modal_morph", 0.0),
        ("timbre_brightness", 0.0),
        ("timbre_warmth", 0.0),
        ("timbre_hardness", 0.0),
        ("timbre_decay", 0.0),
    ];
    DeviceDefinition {
        id,
        name: format!("{} ({})", BUILTIN_MODAL_NAME, MODAL_PRESET_NAMES[idx]),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

/// 构造一台加载内置 66 字节立体声合成器音色基因组（含 4 宏与 Morph 旋钮）的乐器设备。
#[must_use]
pub fn builtin_synth_genome_device(id: EntityId, preset_index: usize) -> DeviceDefinition {
    let idx = preset_index.min(SYNTH_PRESET_NAMES.len() - 1);
    let params = [
        ("synth_preset", idx as f32),
        ("synth_morph_target", idx as f32),
        ("synth_morph", 0.0),
        ("timbre_brightness", 0.0),
        ("timbre_warmth", 0.0),
        ("timbre_punch", 0.0),
        ("timbre_motion", 0.0),
    ];
    DeviceDefinition {
        id,
        name: format!("{} ({})", BUILTIN_INSTRUMENT_NAME, SYNTH_PRESET_NAMES[idx]),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

/// 构造一台加载内置 72 字节民族拉弦/竹管物理建模参数律（含 4 宏与 Morph 旋钮）的乐器设备。
#[must_use]
pub fn builtin_folk_law_device(id: EntityId, preset_index: usize) -> DeviceDefinition {
    let idx = preset_index.min(FOLK_PRESET_NAMES.len() - 1);
    let params = [
        ("folk_preset", idx as f32),
        ("folk_morph_target", idx as f32),
        ("folk_morph", 0.0),
        ("folk_brightness", 0.0),
        ("folk_warmth", 0.0),
        ("folk_expressiveness", 0.0),
        ("folk_air_rosin", 0.0),
    ];
    DeviceDefinition {
        id,
        name: format!("{} ({})", BUILTIN_FOLK_NAME, FOLK_PRESET_NAMES[idx]),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}
