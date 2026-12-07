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

#[cfg(test)]
mod tests {
    use super::*;

    /// 九键表逐字不变：名字、取值、单位（`cutoff_hz` 唯一带单位 `Hz`）。
    #[test]
    fn builtin_instrument_params_are_exactly_the_nine_documented_keys() {
        assert_eq!(BUILTIN_INSTRUMENT_PARAMS.len(), 9);
        let expected: [(&str, f32, Option<&str>); 9] = [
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
        assert_eq!(BUILTIN_INSTRUMENT_PARAMS, expected);
        for (name, value, _) in BUILTIN_INSTRUMENT_PARAMS {
            assert!(value.is_finite(), "{name} 必须有限");
        }
    }

    /// 识别键口径：九键表里 `cutoff_hz` 与六个振荡器键是音源识别键，
    /// `resonance` / `drive` 是音色键、不是识别键；别名 `cutoff` 同样认。
    #[test]
    fn source_param_names_cover_builtin_table() {
        assert_eq!(SYNTH_SOURCE_PARAM_NAMES.len(), 8);
        for (name, _, _) in BUILTIN_INSTRUMENT_PARAMS {
            let expected = !matches!(name, "resonance" | "drive");
            assert_eq!(
                is_synth_source_param(name),
                expected,
                "{name} 的识别键属性必须与引擎 `is_source` 一致"
            );
        }
        assert!(is_synth_source_param("cutoff"));
        assert!(is_synth_source_param("CUTOFF_HZ"), "名字大小写不敏感");
        assert!(!is_synth_source_param("attack_s"), "包络键不是识别键");
        assert!(!is_synth_source_param("lfo_rate_hz"), "LFO 键不是识别键");
        assert!(!is_synth_source_param("reverb_mix"), "未知键不是识别键");
    }

    /// 构造出的设备：名、类、九键、有限值、校验通过 —— 可以直接发声。
    #[test]
    fn builtin_instrument_device_is_a_soundable_instrument() {
        let id = EntityId::new();
        let device = builtin_instrument_device(id);
        assert_eq!(device.id, id);
        assert_eq!(device.name, BUILTIN_INSTRUMENT_NAME);
        assert_eq!(device.kind, DeviceKind::InternalInstrument);
        assert!(!device.bypassed);
        assert_eq!(device.params.len(), 9);
        assert_eq!(device.latency_samples, 0);
        assert!(device.plugin.is_none());
        device.validate().expect("默认乐器必须通过模型层校验");
        assert!(
            device
                .params
                .iter()
                .any(|param| is_synth_source_param(&param.name)),
            "默认乐器必须至少带一个音源识别键"
        );
    }

    /// 模态乐器：13 键、`modal_model` 是唯一识别键、其余 12 键都被消费。
    #[test]
    fn modal_params_have_one_source_key_and_twelve_consumed_knobs() {
        assert_eq!(BUILTIN_MODAL_PARAMS.len(), 13);
        assert_eq!(MODAL_SOURCE_PARAM_NAMES, ["modal_model"]);
        assert_eq!(CONSUMED_MODAL_PARAM_NAMES.len(), 13);
        for (name, value, _) in BUILTIN_MODAL_PARAMS {
            assert!(value.is_finite(), "{name} 必须有限");
            assert!(is_consumed_modal_param(name), "{name} 必须被模态路径承认");
            assert_eq!(
                is_modal_source_param(name),
                name == "modal_model",
                "{name} 的识别键属性"
            );
        }
        assert!(!is_modal_source_param("modal_damping"));
        assert!(is_instrument_source_param("modal_model"));
        assert!(is_instrument_source_param("cutoff_hz"));
        assert!(!is_instrument_source_param("modal_damping"));
        assert!(is_consumed_instrument_param("modal_coupling"));
        assert!(is_consumed_instrument_param("attack_s"));
    }

    /// 构造出的模态设备：名、类、13 键、有限值、模型校验通过。
    #[test]
    fn builtin_modal_device_is_a_soundable_instrument() {
        let id = EntityId::new();
        let device = builtin_modal_device(id);
        assert_eq!(device.id, id);
        assert_eq!(device.name, BUILTIN_MODAL_NAME);
        assert_eq!(device.kind, DeviceKind::InternalInstrument);
        assert!(!device.bypassed);
        assert_eq!(device.params.len(), 13);
        assert_eq!(device.latency_samples, 0);
        assert!(device.plugin.is_none());
        device.validate().expect("默认模态乐器必须通过模型层校验");
        assert!(
            device
                .params
                .iter()
                .any(|param| is_modal_source_param(&param.name)),
            "模态设备必须带 modal_model 识别键"
        );
    }

    /// T-FIX-2002026：默认合成器的形状判定 —— 逐字是、改一处就不是。
    #[test]
    fn is_default_instrument_device_matches_only_the_exact_default_shape() {
        let default = builtin_instrument_device(EntityId::new());
        assert!(
            is_default_instrument_device(&default),
            "刚构造的默认合成器必须被认出"
        );
        // 旁通不参与判定：旁通的默认合成器仍然是没人选过的占位。
        let mut bypassed = default.clone();
        bypassed.bypassed = true;
        assert!(
            is_default_instrument_device(&bypassed),
            "旁通不改变'默认合成器'的身份"
        );
        // 改名 ⇒ 不是。
        let mut renamed = default.clone();
        renamed.name = "Yeban PolySynth".to_owned();
        assert!(
            !is_default_instrument_device(&renamed),
            "改名后的合成器是用户选过的东西，不得被生成替换"
        );
        // 改任一参数值 ⇒ 不是。
        let mut retuned = default.clone();
        retuned.params[0].value = 800.0;
        assert!(
            !is_default_instrument_device(&retuned),
            "改过参数值的合成器是用户动过手的东西，不得被生成替换"
        );
        // 少一个参数 ⇒ 不是。
        let mut shortened = default.clone();
        shortened.params.pop();
        assert!(
            !is_default_instrument_device(&shortened),
            "参数表不全 ⇒ 不是默认合成器"
        );
        // 种类不对 ⇒ 不是。
        let mut effect = default.clone();
        effect.kind = DeviceKind::InternalEffect;
        assert!(
            !is_default_instrument_device(&effect),
            "效果器种类的同名设备不是默认合成器"
        );
    }

    /// T-FIX-2002026：只有"恰好一台默认合成器、无采样器"的轨才算新建 MIDI 轨。
    #[test]
    fn default_synth_slot_only_for_a_track_with_just_the_default_synth() {
        use crate::project::{SamplerBinding, TrackKind, TrackV3};

        let mut track = TrackV3 {
            id: EntityId::new(),
            name: "MIDI 1".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        assert_eq!(
            default_synth_slot(&track),
            None,
            "空设备链不是'只有默认合成器'"
        );
        track
            .devices
            .push(builtin_instrument_device(EntityId::new()));
        assert_eq!(
            default_synth_slot(&track),
            Some(0),
            "恰好一台默认合成器 ⇒ 槽位 0"
        );
        track.sampler = Some(SamplerBinding {
            path: "assets/samples/kit.sfz".to_owned(),
            note_octave_override: None,
        });
        assert_eq!(
            default_synth_slot(&track),
            None,
            "绑了采样器 ⇒ 用户音源优先，不算新建轨"
        );
        track.sampler = None;
        track
            .devices
            .push(builtin_instrument_device(EntityId::new()));
        assert_eq!(
            default_synth_slot(&track),
            None,
            "两台设备 ⇒ 不再是刚建出来的轨"
        );
    }
}
