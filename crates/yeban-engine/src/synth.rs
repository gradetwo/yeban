//! 音符调度与逐轨合成装配：**让渲染量子真的出声**

#[cfg(debug_assertions)]
use yeban_dsp::envelope::AdsrStage;
use yeban_dsp::filter::LadderFilter;
use yeban_dsp::folk_law::{FOLK_TIMBRE_LIBRARY, FolkTimbreLaw, FolkVoice};
use yeban_dsp::math::db_to_gain;
use yeban_dsp::modal::{ModalExcitation, ModalModel, ModalParams, ModalVoice};
use yeban_dsp::oscillator::{
    GLASS, HOLLOW, LfoWave, METALLIC, ORGAN, SAW, SINE, SQUARE, TRIANGLE, VOCAL,
};
pub use yeban_dsp::polysynth::NO_PITCH_SHAPE;
use yeban_dsp::polysynth::{
    LfoTarget, NoteEvent, PolySynth, PolySynthParams, PolySynthTables, phase_increment,
    steal_fade_frames_for,
};
use yeban_dsp::timbre_law::{
    MODAL_TIMBRE_LIBRARY, ModalInstrumentVoice, ModalTimbreLaw, SYNTH_GENOME_LIBRARY,
    SynthTimbreGenome, SynthTimbreStage,
};
use yeban_model::{CurveType, DeviceDefinition, DeviceKind, EntityId, PPQ};
use yeban_sfz::modulation::tune_ratio_from_cents;

use crate::drums::{DRUM_SLOTS, DrumHit, DrumMachine, DrumNoteMap, DrumVoice, DrumsParams};
use crate::sfz_instrument::{PreparedSfz, SfzVoicePool};
use crate::snapshot::{EngineSnapshot, SnapshotError};

/// 每个轨道槽的**模态**声部数（4 ⇒ 可弹四音和弦；定长数组，无堆分配）。
const MODAL_VOICES_PER_TRACK: usize = 4;

/// 每个轨道槽的声部数（复音上限）。
pub use yeban_dsp::polysynth::VOICES_PER_SLOT as VOICES_PER_TRACK;

/// 声部池的**默认轨道槽数**（构造期确定，运行期可覆盖）。
pub const DEFAULT_TRACK_SLOTS: usize = 1024;

/// 声部池支持的**轨道槽**硬上限（构造期校验，`with_track_slots` 越界即钳到它）。
pub const MAX_TRACK_SLOTS: usize = 2048;

/// 声部池的**最少**轨道槽数（至少要能装一条轨）。
pub const MIN_TRACK_SLOTS: usize = 1;

/// 按工程轨数动态预分配时的**余量槽位**（覆盖短暂新增轨与快照投影边缘，避免每次编辑重配）。
pub const TRACK_SLOT_HEADROOM: usize = 32;

/// 按工程实际轨道数计算预分配的轨道槽数（含固定余量，钳到硬上限 [`MAX_TRACK_SLOTS`]）。
///
/// 控制线程在建引擎/快照边界调用并完成一次分配；实时音频回调内不扩容、不分配。
#[must_use]
pub fn track_slots_for_track_count(track_count: usize) -> usize {
    track_count
        .saturating_add(TRACK_SLOT_HEADROOM)
        .clamp(MIN_TRACK_SLOTS, MAX_TRACK_SLOTS)
}

/// ⭐ **lane 组槽**容量（逐件处理，期 5）：组槽与轨槽平行、独立计数。
pub const MAX_LANE_GROUP_SLOTS: usize = 256;

/// ⭐ 渲染体查哪张槽表（期 5）：轨槽与组槽共用同一份渲染实现，本枚举只是
#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotBank {
    /// 轨槽（接线前的唯一槽表）。
    Track,
    /// lane 组槽（期 5）。
    Group,
}

/// 单轨音符调度表的容量上限（条）。
pub const MAX_NOTES_PER_TRACK: usize = 8192;

/// 采样率下限（Hz），与 `yeban_dsp::MIN_SAMPLE_RATE` 同口径。
const MIN_SAMPLE_RATE: f32 = 1_000.0;

/// 滤波器**旁通**时使用的截止频率（Hz）。
const TONE_BYPASS_CUTOFF_HZ: f32 = 20_000.0;

/// 振幅包络的四个**默认值**（秒 / 秒 / 0..1 / 秒）—— ⭐ `T-FIX-273`。
const TONE_DEFAULT_ATTACK_S: f32 = 0.005;
/// 见 [`TONE_DEFAULT_ATTACK_S`]。
const TONE_DEFAULT_DECAY_S: f32 = 0.08;
/// 见 [`TONE_DEFAULT_ATTACK_S`]。
const TONE_DEFAULT_SUSTAIN: f32 = 0.7;
/// 见 [`TONE_DEFAULT_ATTACK_S`]。
const TONE_DEFAULT_RELEASE_S: f32 = 0.05;

/// 包络"时长"参数的钳制：非有限或负值 ⇒ 默认（`0.0` 合法 = 瞬时）。
#[must_use]
fn tone_duration_or_default(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

/// 包络延音电平的钳制：非有限 ⇒ 默认，否则钳到 `0.0 ..= 1.0`（与器件同口径）。
#[must_use]
fn tone_sustain_or_default(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        TONE_DEFAULT_SUSTAIN
    }
}

/// 全局 LFO 的两个**默认值**（Hz / 深度）—— ⭐ `T-FIX-277`。
const TONE_DEFAULT_LFO_RATE_HZ: f32 = 5.0;
/// 见 [`TONE_DEFAULT_LFO_RATE_HZ`]。
const TONE_DEFAULT_LFO_DEPTH: f32 = 0.0;

/// 滤波器包络（`T-FIX-276`）的**器件默认**：`0.0 / 0.0 / 1.0 / 0.0 / 0.0`。
const TONE_DEFAULT_FILTER_ENV_ATTACK_S: f32 = 0.0;
const TONE_DEFAULT_FILTER_ENV_DECAY_S: f32 = 0.0;
const TONE_DEFAULT_FILTER_ENV_SUSTAIN: f32 = 1.0;
const TONE_DEFAULT_FILTER_ENV_RELEASE_S: f32 = 0.0;
const TONE_DEFAULT_FILTER_ENV_DEPTH: f32 = 0.0;

/// 滤波器包络时间的钳制：非有限或负值 ⇒ 默认（`0.0` 秒是合法值 = 立即到位）。
#[must_use]
fn tone_filter_env_time_or_default(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

/// 滤波器包络深度的钳制：非有限或负值 ⇒ `0.0`（关），否则钳到 `0.0 ..= 4.0` 八度。
#[must_use]
fn tone_filter_env_depth_or_default(value: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value.min(4.0)
    } else {
        TONE_DEFAULT_FILTER_ENV_DEPTH
    }
}

/// LFO 速率的钳制：非有限或负值 ⇒ 默认，否则钳到 `0.0 ..= 100.0`
#[must_use]
fn tone_lfo_rate_or_default(value: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value.min(100.0)
    } else {
        TONE_DEFAULT_LFO_RATE_HZ
    }
}

/// LFO 深度的钳制：非有限或负值 ⇒ 默认（`0.0` = 关），否则钳到 `0.0 ..= 1200.0`
#[must_use]
fn tone_lfo_depth_or_default(value: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value.min(1200.0)
    } else {
        TONE_DEFAULT_LFO_DEPTH
    }
}

/// 引擎**波形库**的配方顺序（契约，不是实现细节；0..=4 不可重排，5..=8 追加标准减法波形）。
const ENGINE_WAVE_RECIPES: [(&str, yeban_dsp::oscillator::WaveRecipe); 9] = [
    ("hollow", HOLLOW),
    ("organ", ORGAN),
    ("vocal", VOCAL),
    ("metallic", METALLIC),
    ("glass", GLASS),
    ("sine", SINE),
    ("saw", SAW),
    ("square", SQUARE),
    ("triangle", TRIANGLE),
];

/// `osc1_wave` / `osc2_wave` 的 `f32` 取值 → 波表下标（`u8`）。
fn wave_index(value: Option<f32>) -> u8 {
    match value {
        Some(value) if value.is_finite() => {
            let rounded = value.round();
            if rounded <= 0.0 {
                0
            } else if rounded >= 255.0 {
                255
            } else {
                rounded as u8
            }
        }
        _ => 0,
    }
}

/// 模态乐器（`yeban-dsp` 的 [`ModalVoice`] / [`ModalInstrumentVoice`]）的引擎侧投影。
#[derive(Clone, Copy, Debug, PartialEq)]
struct ModalTone {
    model: ModalModel,
    excitation: ModalExcitation,
    params: ModalParams,
    /// 非空 ⇒ 启用 72 字节紧凑参数律引擎（[`ModalInstrumentVoice`] 原生立体声）。
    law: Option<ModalTimbreLaw>,
}

fn resolve_modal_law_by_index(index: f32) -> Option<ModalTimbreLaw> {
    if !index.is_finite() || MODAL_TIMBRE_LIBRARY.is_empty() {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let idx = (index
        .round()
        .clamp(0.0, (MODAL_TIMBRE_LIBRARY.len() - 1) as f32)) as usize;
    ModalTimbreLaw::decode_ascii(MODAL_TIMBRE_LIBRARY[idx].1).ok()
}

fn resolve_synth_genome_by_index(index: f32) -> Option<SynthTimbreGenome> {
    if !index.is_finite() || SYNTH_GENOME_LIBRARY.is_empty() {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let idx = (index
        .round()
        .clamp(0.0, (SYNTH_GENOME_LIBRARY.len() - 1) as f32)) as usize;
    SynthTimbreGenome::decode_ascii(SYNTH_GENOME_LIBRARY[idx].1).ok()
}

/// 民族拉弦/竹管连续激励物理建模乐器（72 字节 [`FolkTimbreLaw`]）的引擎侧投影。
#[derive(Clone, Copy, Debug, PartialEq)]
struct FolkTone {
    law: FolkTimbreLaw,
}

fn resolve_folk_law_by_index(index: f32) -> Option<FolkTimbreLaw> {
    if !index.is_finite() || FOLK_TIMBRE_LIBRARY.is_empty() {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let idx = (index
        .round()
        .clamp(0.0, (FOLK_TIMBRE_LIBRARY.len() - 1) as f32)) as usize;
    FolkTimbreLaw::decode_ascii(FOLK_TIMBRE_LIBRARY[idx].1).ok()
}

impl FolkTone {
    fn from_projection(tone: DeviceTone) -> Option<Self> {
        let preset_val = tone.folk_preset?;
        let mut law = resolve_folk_law_by_index(preset_val)?;
        if let Some(target_val) = tone.folk_morph_target
            && let Some(morph_amt) = tone.folk_morph.filter(|v| v.is_finite())
        {
            let t = morph_amt.clamp(0.0, 1.0);
            if t > 1e-4
                && let Some(other) = resolve_folk_law_by_index(target_val)
            {
                law = law.lerp(&other, t);
            }
        }
        let b = tone
            .folk_brightness
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0);
        let w = tone
            .folk_warmth
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0);
        let e = tone
            .folk_expressiveness
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0);
        let a = tone
            .folk_air_rosin
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0);
        if b.abs() > 1e-4 || w.abs() > 1e-4 || e.abs() > 1e-4 || a.abs() > 1e-4 {
            law = law.adapt_macros(b, w, e, a);
        }
        Some(Self { law })
    }
}

impl ModalTone {
    fn from_projection(tone: DeviceTone) -> Self {
        if let Some(preset_val) = tone.modal_preset
            && let Some(mut law) = resolve_modal_law_by_index(preset_val)
        {
            if let Some(target_val) = tone.modal_morph_target
                && let Some(morph_amt) = tone.modal_morph.filter(|v| v.is_finite())
            {
                let t = morph_amt.clamp(0.0, 1.0);
                if t > 1e-4
                    && let Some(other) = resolve_modal_law_by_index(target_val)
                {
                    law = ModalTimbreLaw::morph(&law, &other, t);
                }
            }
            let b = tone
                .timbre_brightness
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
                .clamp(-1.0, 1.0);
            let w = tone
                .timbre_warmth
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
                .clamp(-1.0, 1.0);
            let h = tone
                .timbre_hardness
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
                .clamp(-1.0, 1.0);
            let d = tone
                .timbre_decay
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
                .clamp(-1.0, 1.0);
            if b.abs() > 1e-4 || w.abs() > 1e-4 || h.abs() > 1e-4 || d.abs() > 1e-4 {
                law = law.adapt_macros(b, w, h, d);
            }
            return Self {
                model: law.model,
                excitation: law.exciter,
                params: ModalParams::default(),
                law: Some(law),
            };
        }
        let params = ModalParams::default();
        let mut modal = Self {
            model: modal_model(tone.modal_model),
            excitation: modal_excitation(tone.modal_excitation),
            params,
            law: None,
        };
        if let Some(value) = tone.modal_damping.filter(|value| value.is_finite()) {
            modal.params.damping = value.clamp(0.000_1, 1.0);
        }
        if let Some(value) = tone.modal_damping_slope.filter(|value| value.is_finite()) {
            modal.params.damping_slope = value.clamp(0.0, 10.0);
        }
        if let Some(value) = tone.modal_stiffness.filter(|value| value.is_finite()) {
            modal.params.stiffness = value.clamp(0.0, 1.0);
        }
        if let Some(value) = tone.modal_mix.filter(|value| value.is_finite()) {
            modal.params.mix = value.clamp(0.0, 1.0);
        }
        if let Some(value) = tone.modal_aspect.filter(|value| value.is_finite()) {
            modal.params.aspect = value.clamp(0.1, 10.0);
        }
        if let Some(value) = tone.modal_excitation_x.filter(|value| value.is_finite()) {
            modal.params.excitation_x = value.clamp(0.0, 1.0);
        }
        if let Some(value) = tone.modal_excitation_y.filter(|value| value.is_finite()) {
            modal.params.excitation_y = value.clamp(0.0, 1.0);
        }
        if let Some(value) = tone.modal_pickup_x.filter(|value| value.is_finite()) {
            modal.params.pickup_x = value.clamp(0.0, 1.0);
        }
        if let Some(value) = tone.modal_pickup_y.filter(|value| value.is_finite()) {
            modal.params.pickup_y = value.clamp(0.0, 1.0);
        }
        if let Some(value) = tone.modal_coupling.filter(|value| value.is_finite()) {
            modal.params.coupling = value.clamp(0.0, 0.2);
        }
        if let Some(value) = tone.modal_coupling_ratio.filter(|value| value.is_finite()) {
            modal.params.coupling_ratio = value.clamp(0.25, 4.0);
        }
        modal
    }
}

fn modal_model(value: Option<f32>) -> ModalModel {
    match value
        .filter(|value| value.is_finite())
        .map(|v| v.round().clamp(0.0, 3.0) as i32)
    {
        Some(1) => ModalModel::Beam,
        Some(2) => ModalModel::Membrane,
        Some(3) => ModalModel::Plate,
        _ => ModalModel::String,
    }
}

fn modal_excitation(value: Option<f32>) -> ModalExcitation {
    match value.filter(|value| value.is_finite()).map(f32::round) {
        Some(0.0) => ModalExcitation::NoiseBurst,
        Some(2.0) => ModalExcitation::Bowed,
        _ => ModalExcitation::Mallet,
    }
}

/// [`ToneParams::from_devices`] 的**每设备**投影中间量（私有）。
#[derive(Clone, Copy, Default)]
struct DeviceTone {
    cutoff_hz: Option<f32>,
    resonance: Option<f32>,
    drive: Option<f32>,
    osc1_wave: Option<f32>,
    osc2_wave: Option<f32>,
    osc1_level: Option<f32>,
    osc1_detune_cents: Option<f32>,
    osc2_level: Option<f32>,
    osc2_detune_cents: Option<f32>,
    attack_s: Option<f32>,
    decay_s: Option<f32>,
    sustain: Option<f32>,
    release_s: Option<f32>,
    lfo_wave: Option<f32>,
    lfo_rate_hz: Option<f32>,
    lfo_depth: Option<f32>,
    lfo_target: Option<f32>,
    /// ⭐ 滤波器包络（`T-FIX-276`）的五个键。
    filter_env_attack_s: Option<f32>,
    filter_env_decay_s: Option<f32>,
    filter_env_sustain: Option<f32>,
    filter_env_release_s: Option<f32>,
    filter_env_depth: Option<f32>,
    glide_s: Option<f32>,
    fm_amount: Option<f32>,
    fm_ratio: Option<f32>,
    vel_to_cutoff: Option<f32>,
    key_track: Option<f32>,
    /// 模态乐器（`modal_model` 是识别键，其余是旋钮）。
    modal_model: Option<f32>,
    modal_excitation: Option<f32>,
    modal_damping: Option<f32>,
    modal_damping_slope: Option<f32>,
    modal_stiffness: Option<f32>,
    modal_mix: Option<f32>,
    modal_aspect: Option<f32>,
    modal_excitation_x: Option<f32>,
    modal_excitation_y: Option<f32>,
    modal_pickup_x: Option<f32>,
    modal_pickup_y: Option<f32>,
    modal_coupling: Option<f32>,
    modal_coupling_ratio: Option<f32>,
    /// 紧凑物理建模参数律（72 字节 `MODAL_TIMBRE_LIBRARY` 下标 + Morph + 4 宏）。
    modal_preset: Option<f32>,
    modal_morph_target: Option<f32>,
    modal_morph: Option<f32>,
    /// 紧凑立体声合成器基因组（66 字节 `SYNTH_GENOME_LIBRARY` 下标 + Morph + 4 宏）。
    synth_preset: Option<f32>,
    synth_morph_target: Option<f32>,
    synth_morph: Option<f32>,
    timbre_brightness: Option<f32>,
    timbre_warmth: Option<f32>,
    timbre_hardness: Option<f32>,
    timbre_decay: Option<f32>,
    timbre_punch: Option<f32>,
    timbre_motion: Option<f32>,
    /// 民族拉弦/竹管 72 字节参数律（`FOLK_TIMBRE_LIBRARY` 下标 + Morph + 4 宏）。
    folk_preset: Option<f32>,
    folk_morph_target: Option<f32>,
    folk_morph: Option<f32>,
    folk_brightness: Option<f32>,
    folk_warmth: Option<f32>,
    folk_expressiveness: Option<f32>,
    folk_air_rosin: Option<f32>,
}

impl DeviceTone {
    /// 本设备是否是"音色来源"：至少写了一个**识别键**。
    const fn is_source(&self) -> bool {
        self.cutoff_hz.is_some()
            || self.resonance.is_some()
            || self.drive.is_some()
            || self.osc1_wave.is_some()
            || self.osc2_wave.is_some()
            || self.osc1_level.is_some()
            || self.osc1_detune_cents.is_some()
            || self.osc2_level.is_some()
            || self.osc2_detune_cents.is_some()
            || self.attack_s.is_some()
            || self.decay_s.is_some()
            || self.sustain.is_some()
            || self.release_s.is_some()
            || self.lfo_wave.is_some()
            || self.lfo_rate_hz.is_some()
            || self.lfo_depth.is_some()
            || self.lfo_target.is_some()
            || self.filter_env_attack_s.is_some()
            || self.filter_env_decay_s.is_some()
            || self.filter_env_sustain.is_some()
            || self.filter_env_release_s.is_some()
            || self.filter_env_depth.is_some()
            || self.glide_s.is_some()
            || self.fm_amount.is_some()
            || self.fm_ratio.is_some()
            || self.vel_to_cutoff.is_some()
            || self.key_track.is_some()
            || self.modal_model.is_some()
            || self.modal_preset.is_some()
            || self.synth_preset.is_some()
            || self.folk_preset.is_some()
    }
}

/// 内置音色的**引擎侧**参数投影：一个四极梯形低通的三个旋钮 ＋ 两条振荡器支路
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToneParams {
    cutoff_hz: f32,
    resonance: f32,
    drive: f32,
    osc1_level: f32,
    osc1_detune_cents: f32,
    osc2_level: f32,
    osc2_detune_cents: f32,
    bypass: bool,
    osc1_wave: u8,
    osc2_wave: u8,
    attack_s: f32,
    decay_s: f32,
    sustain: f32,
    release_s: f32,
    lfo_wave: LfoWave,
    lfo_rate_hz: f32,
    lfo_depth: f32,
    lfo_target: LfoTarget,
    filter_env_attack_s: f32,
    filter_env_decay_s: f32,
    filter_env_sustain: f32,
    filter_env_release_s: f32,
    filter_env_depth: f32,
    glide_s: f32,
    fm_amount: f32,
    fm_ratio: f32,
    vel_to_cutoff: f32,
    key_track: f32,
    /// 模态乐器：`Some` ⇒ 本轨由 [`ModalVoicePool`] 发声，PolySynth 只保留其
    modal: Option<ModalTone>,
    /// 民族拉弦/竹管乐器：`Some` ⇒ 本轨由 [`FolkVoiceChannel`] 原生立体声发声。
    folk: Option<FolkTone>,
    /// 合成器立体声母带级整形链（`Some` ⇒ 启用 [`SynthTimbreStage`] 模拟暖饱和 + BBD 合唱 + 微空间）。
    synth_stage: Option<SynthTimbreGenome>,
}

impl ToneParams {
    /// 旁通（**默认**）：渲染路径**完全不经过**滤波器。
    #[must_use]
    pub const fn bypass() -> Self {
        Self {
            cutoff_hz: TONE_BYPASS_CUTOFF_HZ,
            resonance: 0.0,
            drive: 0.0,
            osc1_level: 1.0,
            osc1_detune_cents: 0.0,
            osc2_level: 0.0,
            osc2_detune_cents: 0.0,
            bypass: true,
            osc1_wave: 0,
            osc2_wave: 0,
            attack_s: TONE_DEFAULT_ATTACK_S,
            decay_s: TONE_DEFAULT_DECAY_S,
            sustain: TONE_DEFAULT_SUSTAIN,
            release_s: TONE_DEFAULT_RELEASE_S,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: TONE_DEFAULT_LFO_RATE_HZ,
            lfo_depth: TONE_DEFAULT_LFO_DEPTH,
            lfo_target: LfoTarget::Pitch,
            filter_env_attack_s: TONE_DEFAULT_FILTER_ENV_ATTACK_S,
            filter_env_decay_s: TONE_DEFAULT_FILTER_ENV_DECAY_S,
            filter_env_sustain: TONE_DEFAULT_FILTER_ENV_SUSTAIN,
            filter_env_release_s: TONE_DEFAULT_FILTER_ENV_RELEASE_S,
            filter_env_depth: TONE_DEFAULT_FILTER_ENV_DEPTH,
            glide_s: 0.0,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 0.0,
            key_track: 0.0,
            modal: None,
            folk: None,
            synth_stage: None,
        }
    }

    /// 显式配置音色（构造期调用；非有限值退回该参数的默认值）。
    #[must_use]
    pub fn new(cutoff_hz: f32, resonance: f32, drive: f32) -> Self {
        Self {
            cutoff_hz: if cutoff_hz.is_finite() {
                cutoff_hz
            } else {
                12_000.0
            },
            resonance: if resonance.is_finite() {
                resonance.clamp(0.0, 1.0)
            } else {
                0.0
            },
            drive: if drive.is_finite() {
                drive.clamp(0.0, 1.0)
            } else {
                0.0
            },
            osc1_level: 1.0,
            osc1_detune_cents: 0.0,
            osc2_level: 0.0,
            osc2_detune_cents: 0.0,
            bypass: false,
            osc1_wave: 0,
            osc2_wave: 0,
            attack_s: TONE_DEFAULT_ATTACK_S,
            decay_s: TONE_DEFAULT_DECAY_S,
            sustain: TONE_DEFAULT_SUSTAIN,
            release_s: TONE_DEFAULT_RELEASE_S,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: TONE_DEFAULT_LFO_RATE_HZ,
            lfo_depth: TONE_DEFAULT_LFO_DEPTH,
            lfo_target: LfoTarget::Pitch,
            filter_env_attack_s: TONE_DEFAULT_FILTER_ENV_ATTACK_S,
            filter_env_decay_s: TONE_DEFAULT_FILTER_ENV_DECAY_S,
            filter_env_sustain: TONE_DEFAULT_FILTER_ENV_SUSTAIN,
            filter_env_release_s: TONE_DEFAULT_FILTER_ENV_RELEASE_S,
            filter_env_depth: TONE_DEFAULT_FILTER_ENV_DEPTH,
            glide_s: 0.0,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 0.0,
            key_track: 0.0,
            modal: None,
            folk: None,
            synth_stage: None,
        }
    }

    /// 设置两条振荡器支路的**可选**部分（**构造期**；非有限值退回该参数的默认值）。
    #[must_use]
    pub const fn with_oscillators(
        mut self,
        osc1_wave: u8,
        osc2_wave: u8,
        osc2_level: f32,
        osc2_detune_cents: f32,
    ) -> Self {
        self.osc1_wave = osc1_wave;
        self.osc2_wave = osc2_wave;
        self.osc2_level = if osc2_level.is_finite() {
            if osc2_level < 0.0 {
                0.0
            } else if osc2_level > 1.0 {
                1.0
            } else {
                osc2_level
            }
        } else {
            0.0
        };
        self.osc2_detune_cents = if osc2_detune_cents.is_finite() {
            osc2_detune_cents
        } else {
            0.0
        };
        self
    }

    /// 设置**第一条**振荡器支路的电平与失谐（**构造期**；非有限值退回该参数的默认值）。
    #[must_use]
    pub const fn with_osc1(mut self, level: f32, detune_cents: f32) -> Self {
        self.osc1_level = if level.is_finite() {
            if level < 0.0 {
                0.0
            } else if level > 1.0 {
                1.0
            } else {
                level
            }
        } else {
            1.0
        };
        self.osc1_detune_cents = if detune_cents.is_finite() {
            detune_cents
        } else {
            0.0
        };
        self
    }

    /// 设置**振幅包络**四个参数（**构造期**；非法值退回本层的默认值）。
    #[must_use]
    pub fn with_envelope(
        mut self,
        attack_s: f32,
        decay_s: f32,
        sustain: f32,
        release_s: f32,
    ) -> Self {
        self.attack_s = tone_duration_or_default(attack_s, TONE_DEFAULT_ATTACK_S);
        self.decay_s = tone_duration_or_default(decay_s, TONE_DEFAULT_DECAY_S);
        self.sustain = tone_sustain_or_default(sustain);
        self.release_s = tone_duration_or_default(release_s, TONE_DEFAULT_RELEASE_S);
        self
    }

    /// 设置**全局 LFO**四个参数（**构造期**；非法值退回本层的默认值）。
    #[must_use]
    pub fn with_lfo(mut self, wave: LfoWave, rate_hz: f32, depth: f32, target: LfoTarget) -> Self {
        self.lfo_wave = wave;
        self.lfo_rate_hz = tone_lfo_rate_or_default(rate_hz);
        self.lfo_depth = tone_lfo_depth_or_default(depth);
        self.lfo_target = target;
        self
    }

    /// 设置**滤波器包络**（⭐ `T-FIX-276`；秒 / 秒 / 0..1 / 秒 / 八度）。
    #[must_use]
    pub fn with_filter_env(
        mut self,
        attack_s: f32,
        decay_s: f32,
        sustain: f32,
        release_s: f32,
        depth: f32,
    ) -> Self {
        self.filter_env_attack_s =
            tone_filter_env_time_or_default(attack_s, TONE_DEFAULT_FILTER_ENV_ATTACK_S);
        self.filter_env_decay_s =
            tone_filter_env_time_or_default(decay_s, TONE_DEFAULT_FILTER_ENV_DECAY_S);
        self.filter_env_sustain = if sustain.is_finite() {
            sustain.clamp(0.0, 1.0)
        } else {
            TONE_DEFAULT_FILTER_ENV_SUSTAIN
        };
        self.filter_env_release_s =
            tone_filter_env_time_or_default(release_s, TONE_DEFAULT_FILTER_ENV_RELEASE_S);
        self.filter_env_depth = tone_filter_env_depth_or_default(depth);
        self
    }

    /// 从模型层的设备链投影（**控制线程**；见本节文档的投影规则）。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition]) -> Self {
        for device in devices {
            if device.bypassed || device.kind != DeviceKind::InternalInstrument {
                continue;
            }
            let mut tone = DeviceTone::default();
            for param in &device.params {
                let name = param.name.to_ascii_lowercase();
                match name.as_str() {
                    "cutoff_hz" | "cutoff" => tone.cutoff_hz = Some(param.value),
                    "resonance" | "res" => tone.resonance = Some(param.value),
                    "drive" => tone.drive = Some(param.value),
                    "osc1_wave" => tone.osc1_wave = Some(param.value),
                    "osc2_wave" => tone.osc2_wave = Some(param.value),
                    "osc1_level" => tone.osc1_level = Some(param.value),
                    "osc1_detune_cents" => tone.osc1_detune_cents = Some(param.value),
                    "osc2_level" => tone.osc2_level = Some(param.value),
                    "osc2_detune_cents" => tone.osc2_detune_cents = Some(param.value),
                    "attack_s" => tone.attack_s = Some(param.value),
                    "decay_s" => tone.decay_s = Some(param.value),
                    "sustain" => tone.sustain = Some(param.value),
                    "release_s" => tone.release_s = Some(param.value),
                    "lfo_wave" => tone.lfo_wave = Some(param.value),
                    "lfo_rate_hz" => tone.lfo_rate_hz = Some(param.value),
                    "lfo_depth" => tone.lfo_depth = Some(param.value),
                    "lfo_target" => tone.lfo_target = Some(param.value),
                    "filter_env_attack_s" => tone.filter_env_attack_s = Some(param.value),
                    "filter_env_decay_s" => tone.filter_env_decay_s = Some(param.value),
                    "filter_env_sustain" => tone.filter_env_sustain = Some(param.value),
                    "filter_env_release_s" => tone.filter_env_release_s = Some(param.value),
                    "filter_env_depth" => tone.filter_env_depth = Some(param.value),
                    "glide_s" | "portamento_s" => tone.glide_s = Some(param.value),
                    "fm_amount" => tone.fm_amount = Some(param.value),
                    "fm_ratio" => tone.fm_ratio = Some(param.value),
                    "vel_to_cutoff" => tone.vel_to_cutoff = Some(param.value),
                    "key_track" => tone.key_track = Some(param.value),
                    "modal_model" => tone.modal_model = Some(param.value),
                    "modal_excitation" => tone.modal_excitation = Some(param.value),
                    "modal_damping" => tone.modal_damping = Some(param.value),
                    "modal_damping_slope" => tone.modal_damping_slope = Some(param.value),
                    "modal_stiffness" => tone.modal_stiffness = Some(param.value),
                    "modal_mix" => tone.modal_mix = Some(param.value),
                    "modal_aspect" => tone.modal_aspect = Some(param.value),
                    "modal_excitation_x" => tone.modal_excitation_x = Some(param.value),
                    "modal_excitation_y" => tone.modal_excitation_y = Some(param.value),
                    "modal_pickup_x" => tone.modal_pickup_x = Some(param.value),
                    "modal_pickup_y" => tone.modal_pickup_y = Some(param.value),
                    "modal_coupling" => tone.modal_coupling = Some(param.value),
                    "modal_coupling_ratio" => tone.modal_coupling_ratio = Some(param.value),
                    "modal_preset" => tone.modal_preset = Some(param.value),
                    "modal_morph_target" => tone.modal_morph_target = Some(param.value),
                    "modal_morph" => tone.modal_morph = Some(param.value),
                    "synth_preset" => tone.synth_preset = Some(param.value),
                    "synth_morph_target" => tone.synth_morph_target = Some(param.value),
                    "synth_morph" => tone.synth_morph = Some(param.value),
                    "timbre_brightness" => tone.timbre_brightness = Some(param.value),
                    "timbre_warmth" => tone.timbre_warmth = Some(param.value),
                    "timbre_hardness" => tone.timbre_hardness = Some(param.value),
                    "timbre_decay" => tone.timbre_decay = Some(param.value),
                    "timbre_punch" => tone.timbre_punch = Some(param.value),
                    "timbre_motion" => tone.timbre_motion = Some(param.value),
                    "folk_preset" => tone.folk_preset = Some(param.value),
                    "folk_morph_target" => tone.folk_morph_target = Some(param.value),
                    "folk_morph" => tone.folk_morph = Some(param.value),
                    "folk_brightness" => tone.folk_brightness = Some(param.value),
                    "folk_warmth" => tone.folk_warmth = Some(param.value),
                    "folk_expressiveness" => tone.folk_expressiveness = Some(param.value),
                    "folk_air_rosin" => tone.folk_air_rosin = Some(param.value),
                    _ => {}
                }
            }
            if tone.is_source() {
                if tone.folk_preset.is_some()
                    && let Some(folk) = FolkTone::from_projection(tone)
                {
                    return Self::bypass().with_folk(folk);
                }
                if tone.modal_preset.is_some() || tone.modal_model.is_some() {
                    return Self::bypass().with_modal(ModalTone::from_projection(tone));
                }
                if let Some(preset_val) = tone.synth_preset
                    && let Some(mut genome) = resolve_synth_genome_by_index(preset_val)
                {
                    if let Some(target_val) = tone.synth_morph_target
                        && let Some(morph_amt) = tone.synth_morph.filter(|v| v.is_finite())
                    {
                        let t = morph_amt.clamp(0.0, 1.0);
                        if t > 1e-4
                            && let Some(other) = resolve_synth_genome_by_index(target_val)
                        {
                            genome = SynthTimbreGenome::morph(&genome, &other, t);
                        }
                    }
                    let b = tone
                        .timbre_brightness
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0)
                        .clamp(-1.0, 1.0);
                    let w = tone
                        .timbre_warmth
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0)
                        .clamp(-1.0, 1.0);
                    let pu = tone
                        .timbre_punch
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0)
                        .clamp(-1.0, 1.0);
                    let mo = tone
                        .timbre_motion
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0)
                        .clamp(-1.0, 1.0);
                    if b.abs() > 1e-4 || w.abs() > 1e-4 || pu.abs() > 1e-4 || mo.abs() > 1e-4 {
                        genome = genome.adapt_macros(b, w, pu, mo);
                    }
                    return Self::from_synth_genome(genome);
                }
                return Self::from_projection(tone);
            }
        }
        Self::bypass()
    }

    /// 由投影出来的原始字段组装（`cutoff_hz` 缺失时：只有正的 resonance/filter_env_depth 才按 schema 缺省 20 kHz 武装滤波器；
    /// 单独写 `resonance=0` / `filter_env_depth=0` 不再把缺省旁通暗改成 1 kHz 低通）。
    fn from_projection(tone: DeviceTone) -> Self {
        let base = match tone.cutoff_hz {
            Some(cutoff_hz) => Self::new(
                cutoff_hz,
                tone.resonance.unwrap_or(0.0),
                tone.drive.unwrap_or(0.0),
            ),
            None if tone.filter_env_depth.unwrap_or(0.0) > 0.0
                || tone.resonance.unwrap_or(0.0) > 0.0
                || tone.vel_to_cutoff.unwrap_or(0.0) > 0.0
                || tone.key_track.unwrap_or(0.0) > 0.0 =>
            {
                let default_cutoff = if tone.vel_to_cutoff.unwrap_or(0.0) > 0.0
                    || tone.key_track.unwrap_or(0.0) > 0.0
                {
                    2_000.0
                } else {
                    TONE_BYPASS_CUTOFF_HZ
                };
                Self::new(
                    default_cutoff,
                    tone.resonance.unwrap_or(0.0),
                    tone.drive.unwrap_or(0.0),
                )
            }
            None if tone.drive.is_some() => Self::new(
                TONE_BYPASS_CUTOFF_HZ,
                tone.resonance.unwrap_or(0.0),
                tone.drive.unwrap_or(0.0),
            ),
            None => Self::bypass(),
        };
        base.with_oscillators(
            wave_index(tone.osc1_wave),
            wave_index(tone.osc2_wave),
            tone.osc2_level.unwrap_or(0.0),
            tone.osc2_detune_cents.unwrap_or(0.0),
        )
        .with_osc1(
            tone.osc1_level.unwrap_or(1.0),
            tone.osc1_detune_cents.unwrap_or(0.0),
        )
        .with_envelope(
            tone.attack_s.unwrap_or(TONE_DEFAULT_ATTACK_S),
            tone.decay_s.unwrap_or(TONE_DEFAULT_DECAY_S),
            tone.sustain.unwrap_or(TONE_DEFAULT_SUSTAIN),
            tone.release_s.unwrap_or(TONE_DEFAULT_RELEASE_S),
        )
        .with_lfo(
            LfoWave::from_index(wave_index(tone.lfo_wave)),
            tone.lfo_rate_hz.unwrap_or(TONE_DEFAULT_LFO_RATE_HZ),
            tone.lfo_depth.unwrap_or(TONE_DEFAULT_LFO_DEPTH),
            LfoTarget::from_index(wave_index(tone.lfo_target)),
        )
        .with_filter_env(
            tone.filter_env_attack_s
                .unwrap_or(TONE_DEFAULT_FILTER_ENV_ATTACK_S),
            tone.filter_env_decay_s
                .unwrap_or(TONE_DEFAULT_FILTER_ENV_DECAY_S),
            tone.filter_env_sustain
                .unwrap_or(TONE_DEFAULT_FILTER_ENV_SUSTAIN),
            tone.filter_env_release_s
                .unwrap_or(TONE_DEFAULT_FILTER_ENV_RELEASE_S),
            tone.filter_env_depth
                .unwrap_or(TONE_DEFAULT_FILTER_ENV_DEPTH),
        )
        .with_glide(tone.glide_s.unwrap_or(0.0))
        .with_fm(tone.fm_amount.unwrap_or(0.0), tone.fm_ratio.unwrap_or(2.0))
        .with_filter_tracking(
            tone.vel_to_cutoff.unwrap_or(0.0),
            tone.key_track.unwrap_or(0.0),
        )
    }

    /// 由 66 字节合成器音色基因组构造完整引擎音色投影（含立体声 [`SynthTimbreStage`]）。
    #[must_use]
    fn from_synth_genome(genome: SynthTimbreGenome) -> Self {
        let max_tbl = ENGINE_WAVE_RECIPES.len().saturating_sub(1) as u8;
        let base = if genome.filter_bypass {
            Self::bypass()
        } else {
            Self::new(genome.cutoff_hz, genome.resonance, genome.drive)
        };
        let mut out = base
            .with_oscillators(
                genome.osc1_table.min(max_tbl),
                genome.osc2_table.min(max_tbl),
                genome.osc2_level,
                genome.osc2_detune_cents,
            )
            .with_osc1(genome.osc1_level, 0.0)
            .with_envelope(
                genome.attack_s,
                genome.decay_s,
                genome.sustain,
                genome.release_s,
            )
            .with_lfo(
                genome.lfo_wave,
                genome.lfo_rate_hz,
                genome.lfo_depth_norm,
                genome.lfo_target,
            )
            .with_filter_env(
                genome.filter_env_attack_s,
                genome.filter_env_decay_s,
                genome.filter_env_sustain,
                genome.filter_env_release_s,
                genome.filter_env_depth,
            )
            .with_glide(genome.glide_s)
            .with_fm(genome.fm_amount, genome.fm_ratio)
            .with_filter_tracking(genome.vel_to_cutoff, genome.key_track);
        out.synth_stage = Some(genome);
        out
    }

    /// 本轨的立体声合成器母带级整形链基因组（`None` ⇒ 直出单声道 PolySynth）。
    #[must_use]
    const fn synth_stage(&self) -> Option<SynthTimbreGenome> {
        self.synth_stage
    }

    /// 挂上模态乐器投影（构造期；`modal_model` 是识别键 ⇒ PolySynth 旁通）。
    #[must_use]
    const fn with_modal(mut self, modal: ModalTone) -> Self {
        self.modal = Some(modal);
        self
    }

    /// 本轨的模态乐器投影（`None` ⇒ 本轨不是模态音源）。
    #[must_use]
    const fn modal(&self) -> Option<ModalTone> {
        self.modal
    }

    /// 本轨是否是模态音源。
    #[must_use]
    pub const fn is_modal(&self) -> bool {
        self.modal.is_some()
    }

    /// 挂上民族拉弦/竹管乐器投影（构造期；`folk_preset` 是识别键 ⇒ PolySynth 旁通）。
    #[must_use]
    const fn with_folk(mut self, folk: FolkTone) -> Self {
        self.folk = Some(folk);
        self
    }

    /// 本轨的民族拉弦/竹管投影（`None` ⇒ 本轨不是民族乐器音源）。
    #[must_use]
    const fn folk(&self) -> Option<FolkTone> {
        self.folk
    }

    /// 本轨是否是民族拉弦/竹管音源。
    #[must_use]
    pub const fn is_folk(&self) -> bool {
        self.folk.is_some()
    }

    /// 是否旁通。
    #[must_use]
    pub const fn is_bypass(&self) -> bool {
        self.bypass
    }

    /// 截止频率 (Hz)。
    #[must_use]
    pub const fn cutoff_hz(&self) -> f32 {
        self.cutoff_hz
    }

    /// 共振（0..1 旋钮值）。
    #[must_use]
    pub const fn resonance(&self) -> f32 {
        self.resonance
    }

    /// 驱动（0..1 旋钮值）。
    #[must_use]
    pub const fn drive(&self) -> f32 {
        self.drive
    }

    /// 振荡器 1 的波形下标（见 [`ENGINE_WAVE_RECIPES`]）。
    #[must_use]
    pub const fn osc1_wave(&self) -> u8 {
        self.osc1_wave
    }

    /// 振荡器 1 的电平（`0.0` = 关；历史默认 `1.0` = 满）。
    #[must_use]
    pub const fn osc1_level(&self) -> f32 {
        self.osc1_level
    }

    /// 振荡器 1 的失谐（音分；历史默认 `0.0`）。
    #[must_use]
    pub const fn osc1_detune_cents(&self) -> f32 {
        self.osc1_detune_cents
    }

    /// 振荡器 2 的波形下标（见 [`ENGINE_WAVE_RECIPES`]）。
    #[must_use]
    pub const fn osc2_wave(&self) -> u8 {
        self.osc2_wave
    }

    /// 振荡器 2 的电平（`0.0` = 关）。
    #[must_use]
    pub const fn osc2_level(&self) -> f32 {
        self.osc2_level
    }

    /// 振荡器 2 的失谐（音分）。
    #[must_use]
    pub const fn osc2_detune_cents(&self) -> f32 {
        self.osc2_detune_cents
    }

    /// 起振时间（秒；⭐ `T-FIX-273`）。
    #[must_use]
    pub const fn attack_s(&self) -> f32 {
        self.attack_s
    }

    /// 衰减时间（秒；⭐ `T-FIX-273`）。
    #[must_use]
    pub const fn decay_s(&self) -> f32 {
        self.decay_s
    }

    /// 延音电平（0..1；⭐ `T-FIX-273`）。
    #[must_use]
    pub const fn sustain(&self) -> f32 {
        self.sustain
    }

    /// 释放时间（秒；⭐ `T-FIX-273`）。
    #[must_use]
    pub const fn release_s(&self) -> f32 {
        self.release_s
    }

    /// 全局 LFO 的波形（⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_wave(&self) -> LfoWave {
        self.lfo_wave
    }

    /// 全局 LFO 的速率（Hz；⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_rate_hz(&self) -> f32 {
        self.lfo_rate_hz
    }

    /// 全局 LFO 的深度（⭐ `T-FIX-277`；量纲按目标解释，见 [`Self::with_lfo`]）。
    #[must_use]
    pub const fn lfo_depth(&self) -> f32 {
        self.lfo_depth
    }

    /// 全局 LFO 的调制目标（⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_target(&self) -> LfoTarget {
        self.lfo_target
    }

    /// 滤波器包络的起振时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_attack_s(&self) -> f32 {
        self.filter_env_attack_s
    }

    /// 滤波器包络的衰减时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_decay_s(&self) -> f32 {
        self.filter_env_decay_s
    }

    /// 滤波器包络的延音电平（0..1；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_sustain(&self) -> f32 {
        self.filter_env_sustain
    }

    /// 滤波器包络的释放时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_release_s(&self) -> f32 {
        self.filter_env_release_s
    }

    /// 滤波器包络的深度（八度；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_depth(&self) -> f32 {
        self.filter_env_depth
    }

    /// 设置滑音 / Portamento 时间常数（秒，`0.0..=2.0`）。
    #[must_use]
    pub fn with_glide(mut self, glide_s: f32) -> Self {
        self.glide_s = if glide_s.is_finite() && glide_s > 0.0 {
            glide_s.clamp(0.0, 2.0)
        } else {
            0.0
        };
        self
    }

    /// 当前滑音时间常数（秒）。
    #[must_use]
    pub const fn glide_s(&self) -> f32 {
        self.glide_s
    }

    /// 设置 2-op FM 调制深度与频率比。
    #[must_use]
    pub fn with_fm(mut self, fm_amount: f32, fm_ratio: f32) -> Self {
        self.fm_amount = if fm_amount.is_finite() && fm_amount > 0.0 {
            fm_amount.clamp(0.0, 8.0)
        } else {
            0.0
        };
        self.fm_ratio = if fm_ratio.is_finite() && fm_ratio > 0.0 {
            fm_ratio.clamp(0.5, 16.0)
        } else {
            2.0
        };
        self
    }

    /// 设置力度到截止频率（八度）与键位追踪（0..=1）。
    #[must_use]
    pub fn with_filter_tracking(mut self, vel_to_cutoff: f32, key_track: f32) -> Self {
        self.vel_to_cutoff = if vel_to_cutoff.is_finite() && vel_to_cutoff > 0.0 {
            vel_to_cutoff.clamp(0.0, 4.0)
        } else {
            0.0
        };
        self.key_track = if key_track.is_finite() && key_track > 0.0 {
            key_track.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    /// 在给定采样率下武装一个滤波器（**构造期**：含 `tan`，超越函数类）。
    #[must_use]
    pub fn filter(&self, sample_rate: f32) -> LadderFilter {
        let mut filter = LadderFilter::new();
        filter.configure(sample_rate, self.cutoff_hz, self.resonance, self.drive);
        filter
    }

    /// 一条振荡器支路的器件参数（**构造期**）。
    fn osc_settings(table: u8, level: f32, detune_cents: f32) -> yeban_dsp::polysynth::OscSettings {
        yeban_dsp::polysynth::OscSettings::new(usize::from(table), level, detune_cents)
    }

    /// 投影到 DSP 器件的参数（构造期/快照边界；由 [`SynthEngine`] 调用）。
    #[must_use]
    pub fn poly_synth_params(&self) -> PolySynthParams {
        PolySynthParams::new()
            .with_oscillators(
                Self::osc_settings(self.osc1_wave, self.osc1_level, self.osc1_detune_cents),
                Self::osc_settings(self.osc2_wave, self.osc2_level, self.osc2_detune_cents),
            )
            .with_filter(self.cutoff_hz, self.resonance, self.drive, self.bypass)
            .with_envelope(self.attack_s, self.decay_s, self.sustain, self.release_s)
            .with_lfo(
                self.lfo_wave,
                self.lfo_rate_hz,
                self.lfo_depth,
                self.lfo_target,
            )
            .with_filter_env(
                self.filter_env_attack_s,
                self.filter_env_decay_s,
                self.filter_env_sustain,
                self.filter_env_release_s,
                self.filter_env_depth,
            )
            .with_glide(self.glide_s)
            .with_fm(self.fm_amount, self.fm_ratio)
            .with_filter_tracking(self.vel_to_cutoff, self.key_track)
    }
}

impl Default for ToneParams {
    fn default() -> Self {
        Self::bypass()
    }
}

/// ⭐ `#341`：`at` 这一刻**更早开始且尚未结束**的音符数（`trigger=first` / `legato` 的输入）。
fn held_before(notes: &[ScheduledNote], index: usize, at: u64) -> u32 {
    let held = notes[..index]
        .iter()
        .filter(|other| other.end_sample > at)
        .count();
    u32::try_from(held).unwrap_or(u32::MAX)
}

/// 构造期算好的**一个已调度音符**（实时侧只读）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledNote {
    /// 起点（绝对样本位置，从工程 tick 0 起算）。
    start_sample: u64,
    /// 终点（绝对样本位置）；`end_sample > start_sample` 恒成立。
    end_sample: u64,
    /// MIDI 音高（诊断与判据用）。
    pitch: u8,
    /// MIDI 力度（诊断与判据用）。
    velocity: u8,
    /// 回放频率 (Hz)：`note_to_hz(pitch)`，构造期算好（超越函数类，D32 §2）。
    freq_hz: f32,
    /// 整数相位增量：`round(freq_hz / sample_rate × 2³²)`，钳到 `1..=u32::MAX`。
    phase_inc: u32,
    /// 逐样本增益：`velocity/127 × db_to_gain(track.volume_db) × 可闻门`。
    gain: f32,
    /// ⭐ 音高形状下标（[`NoteSchedule::pitch_shapes`]；[`NO_PITCH_SHAPE`] = 无）。
    pitch_shape: u16,
    /// 构造期预计算的“更早开始且尚未结束”的音符数（`trigger=first`/`legato` O(1) 读取）。
    held_before: u32,
    /// 逐音微分音偏移（音分；`0.0` = 标准 12-TET，供 SFZ 与下游读数）。
    detune_cents: f32,
}

impl ScheduledNote {
    /// 组装一个已调度音符（由 [`crate::snapshot`] 的投影调用）。
    #[must_use]
    pub fn new(
        start_sample: u64,
        end_sample: u64,
        pitch: u8,
        velocity: u8,
        freq_hz: f32,
        gain: f32,
        sample_rate: f32,
    ) -> Self {
        Self {
            start_sample,
            end_sample,
            pitch,
            velocity,
            freq_hz,
            phase_inc: phase_increment(freq_hz, sample_rate),
            gain,
            pitch_shape: NO_PITCH_SHAPE,
            held_before: 0,
            detune_cents: 0.0,
        }
    }

    /// 构造期预计算的在 `start_sample` 时刻仍被按住的更早音符数。
    #[must_use]
    pub const fn held_before(&self) -> u32 {
        self.held_before
    }

    /// ⭐ 挂一个音高形状下标（`#311b`；由 [`crate::snapshot`] 的投影调用）。
    #[must_use]
    pub const fn with_pitch_shape(mut self, shape: u16) -> Self {
        self.pitch_shape = shape;
        self
    }

    /// 把本音符终点收窄到 `end_sample`（`end_sample > start_sample` 由调用方保证）。
    /// 用于延音踏板下同音重触发时制音旧声部（`crate::snapshot` 的投影期裁剪）。
    pub(crate) fn truncate_end_sample(&mut self, end_sample: u64) {
        debug_assert!(end_sample > self.start_sample);
        self.end_sample = end_sample;
    }

    /// ⭐ 本音符的音高形状下标（[`NO_PITCH_SHAPE`] = 无）。
    #[must_use]
    pub const fn pitch_shape(&self) -> u16 {
        self.pitch_shape
    }

    /// 挂一个逐音微分音偏移（音分；由 [`crate::snapshot`] 投影调用）。
    #[must_use]
    pub fn with_detune_cents(mut self, detune_cents: f32) -> Self {
        self.detune_cents = if detune_cents.is_finite() {
            detune_cents
        } else {
            0.0
        };
        self
    }

    /// 逐音微分音偏移（音分）。
    #[must_use]
    pub const fn detune_cents(&self) -> f32 {
        self.detune_cents
    }

    /// 起点（绝对样本位置）。
    #[must_use]
    pub const fn start_sample(&self) -> u64 {
        self.start_sample
    }

    /// 终点（绝对样本位置，开区间）。
    #[must_use]
    pub const fn end_sample(&self) -> u64 {
        self.end_sample
    }

    /// MIDI 音高。
    #[must_use]
    pub const fn pitch(&self) -> u8 {
        self.pitch
    }

    /// MIDI 力度。
    #[must_use]
    pub const fn velocity(&self) -> u8 {
        self.velocity
    }

    /// 回放频率 (Hz)。
    #[must_use]
    pub const fn freq_hz(&self) -> f32 {
        self.freq_hz
    }

    /// 整数相位增量（每样本，`2³²` 定标）。
    #[must_use]
    pub const fn phase_inc(&self) -> u32 {
        self.phase_inc
    }

    /// 逐样本增益。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 本音符的样本跨度（帧）。
    #[must_use]
    pub const fn frames(&self) -> u64 {
        self.end_sample.saturating_sub(self.start_sample)
    }
}

/// ⭐ **弯音曲线上的一个点**（`#311b`）：音符局部**样本**偏移 ＋ 音分。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BendPoint {
    /// 音符局部样本偏移（`tick × samples_per_tick` 四舍五入）。
    offset_samples: u64,
    /// 相对 `MidiNote::pitch` 的音分偏移（模型已保证 `-1200..=1200`）。
    cents: f32,
}

impl BendPoint {
    /// 组装一个弯音点（构造期；偏移与音分都是模型投影算好的）。
    #[must_use]
    pub const fn new(offset_samples: u64, cents: f32) -> Self {
        Self {
            offset_samples,
            cents,
        }
    }

    /// 音符局部样本偏移。
    #[must_use]
    pub const fn offset_samples(&self) -> u64 {
        self.offset_samples
    }

    /// 音分偏移。
    #[must_use]
    pub const fn cents(&self) -> f32 {
        self.cents
    }
}

/// ⭐ **滑音段**（`#311b`；`ADR-0012` D9 的落地形态）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlideSpan {
    /// 滑音时长（音符局部样本数）；模型保证 `duration_ticks != 0`，这里再防一次 0。
    end_samples: u64,
    /// 目标音高相对本音符的音分偏移（`(target − pitch) × 100`）。
    target_cents: f32,
    /// 曲线形状（`CurveType::ease` 是唯一实现）。
    curve: CurveType,
}

impl SlideSpan {
    /// 组装一个滑音段（构造期）。
    #[must_use]
    pub const fn new(end_samples: u64, target_cents: f32, curve: CurveType) -> Self {
        Self {
            end_samples,
            target_cents,
            curve,
        }
    }

    /// 滑音时长（音符局部样本数）。
    #[must_use]
    pub const fn end_samples(&self) -> u64 {
        self.end_samples
    }

    /// 目标音分偏移。
    #[must_use]
    pub const fn target_cents(&self) -> f32 {
        self.target_cents
    }

    /// 曲线形状。
    #[must_use]
    pub const fn curve(&self) -> CurveType {
        self.curve
    }

    /// 音符局部 `local` 处的滑音音分。
    #[must_use]
    pub fn cents_at(&self, local: u64) -> f32 {
        if self.end_samples == 0 || local >= self.end_samples {
            return self.target_cents;
        }
        #[allow(clippy::cast_precision_loss)]
        let t = local as f32 / self.end_samples as f32;
        self.target_cents * self.curve.ease(t)
    }
}

/// ⭐ **一个音符的音高形状**（`#311b`）：弯音曲线 ＋ 滑音，**相加**（`D9`）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PitchShape {
    /// 弯音点（构造期已按样本偏移**升序**；空 = 无弯音）。
    bend: Vec<BendPoint>,
    /// 滑音（`None` = 无滑音）。
    slide: Option<SlideSpan>,
    /// 连续连击（ratchet）脉冲相对原始音符起点的样本偏移。
    sample_offset: u64,
}

impl PitchShape {
    /// 组装一个音高形状（构造期；`bend` 必须已按偏移升序）。
    #[must_use]
    pub const fn new(bend: Vec<BendPoint>, slide: Option<SlideSpan>) -> Self {
        Self {
            bend,
            slide,
            sample_offset: 0,
        }
    }

    /// 返回叠加样本相位偏移后的副本（供 ratchet 连续弯音/滑音相位使用）。
    #[must_use]
    pub fn with_sample_offset(&self, sample_offset: u64) -> Self {
        Self {
            bend: self.bend.clone(),
            slide: self.slide,
            sample_offset: self.sample_offset.saturating_add(sample_offset),
        }
    }

    /// 弯音点（只读；诊断/判据用）。
    #[must_use]
    pub fn bend(&self) -> &[BendPoint] {
        &self.bend
    }

    /// 滑音段（只读；诊断/判据用）。
    #[must_use]
    pub const fn slide(&self) -> Option<&SlideSpan> {
        self.slide.as_ref()
    }

    /// 本形状是否**恒为 0**（空弯音 ＋ 无滑音）⇒ 投影可以不给它建表项。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bend.is_empty() && self.slide.is_none()
    }

    /// ⭐ 音符局部 `local` 处的**总音分**（弯音 ＋ 滑音；`D9`）。
    #[must_use]
    pub fn cents_at(&self, local: u64) -> f32 {
        let at = local.saturating_add(self.sample_offset);
        self.bend_cents_at(at) + self.slide_cents_at(at)
    }

    /// 弯音部分（`D4` 首点前取 0、`D5` 线性插值、末点后保持）。
    #[must_use]
    pub fn bend_cents_at(&self, local: u64) -> f32 {
        let first = some_or_return!(self.bend.first(), 0.0);
        if local < first.offset_samples {
            return 0.0;
        }
        let index = self
            .bend
            .partition_point(|point| point.offset_samples <= local);
        let lower = &self.bend[index - 1];
        let Some(upper) = self.bend.get(index) else {
            return lower.cents;
        };
        let span = upper.offset_samples - lower.offset_samples;
        if span == 0 {
            return upper.cents;
        }
        #[allow(clippy::cast_precision_loss)]
        let t = (local - lower.offset_samples) as f32 / span as f32;
        lower.cents + (upper.cents - lower.cents) * t
    }

    /// 滑音部分（`D9`；端点精确）。
    #[must_use]
    pub fn slide_cents_at(&self, local: u64) -> f32 {
        self.slide
            .as_ref()
            .map_or(0.0, |slide| slide.cents_at(local))
    }
}

/// 单轨的音符调度表（按 `start_sample` 升序，构造期分配、实时侧只读；`Arc` 共享使 `Clone` O(1)）。
#[derive(Clone, Debug, PartialEq)]
pub struct NoteSchedule {
    notes: Option<std::sync::Arc<[ScheduledNote]>>,
    /// ⭐ 本轨的**轨增益门**（可闻门 ＝ 静音/独奏 × 推子；⛔ 与力度无关）。
    track_gain: f32,
    /// ⭐ B8 轨级调律偏移（音分；缺省 `0.0` ⇒ 乘子恰 `1.0`）。
    tune_cents: f32,
    /// ⭐ **音高形状旁表**（`#311b`）：`ScheduledNote::pitch_shape` 是它的下标。
    pitch_shapes: Option<std::sync::Arc<[PitchShape]>>,
}

impl Default for NoteSchedule {
    /// 空表 ＋ **单位轨增益**（`1.0`，⛔ 不是 `0.0`：默认不是静音）＋ **零调律偏移**。
    fn default() -> Self {
        Self {
            notes: None,
            track_gain: 1.0,
            tune_cents: 0.0,
            pitch_shapes: None,
        }
    }
}

impl NoteSchedule {
    /// 由**已排序**的音符序列构造（轨增益门 ＝ **单位增益** `1.0`；调律偏移 ＝ `0.0`）。
    /// 构造期以 O(N log N) 扫描线预计算每颗音符的 `held_before`，实时触发期直接 O(1) 读取。
    #[must_use]
    pub fn from_sorted(mut notes: Vec<ScheduledNote>) -> Self {
        if notes.len() > 1 {
            if notes
                .windows(2)
                .all(|w| w[0].start_sample <= w[1].start_sample)
            {
                let mut active_ends: std::collections::BinaryHeap<std::cmp::Reverse<u64>> =
                    std::collections::BinaryHeap::new();
                for note in &mut notes {
                    while let Some(&std::cmp::Reverse(end)) = active_ends.peek() {
                        if end <= note.start_sample {
                            active_ends.pop();
                        } else {
                            break;
                        }
                    }
                    note.held_before = u32::try_from(active_ends.len()).unwrap_or(u32::MAX);
                    active_ends.push(std::cmp::Reverse(note.end_sample));
                }
            } else {
                for idx in 0..notes.len() {
                    let at = notes[idx].start_sample;
                    notes[idx].held_before = held_before(&notes, idx, at);
                }
            }
        }
        Self {
            notes: (!notes.is_empty()).then(|| notes.into()),
            track_gain: 1.0,
            tune_cents: 0.0,
            pitch_shapes: None,
        }
    }

    /// ⭐ 写入本轨的音高形状旁表（构造期；见 [`Self::pitch_shapes`]）。
    #[must_use]
    pub fn with_pitch_shapes(mut self, pitch_shapes: Vec<PitchShape>) -> Self {
        self.pitch_shapes = (!pitch_shapes.is_empty()).then(|| pitch_shapes.into());
        self
    }

    /// ⭐ 本轨的音高形状旁表（只读）。
    #[must_use]
    pub fn pitch_shapes(&self) -> &[PitchShape] {
        self.pitch_shapes.as_deref().unwrap_or(&[])
    }

    /// ⭐ 本轨是否有**任何**音高形状（判断"要不要传探针"的唯一入口）。
    #[must_use]
    pub fn has_pitch_shapes(&self) -> bool {
        self.pitch_shapes.is_some()
    }

    /// ⭐ 形状 `shape` 在音符局部 `local` 处的总音分（弯音 ＋ 滑音）。
    #[must_use]
    pub fn cents_at(&self, shape: u16, local: u64) -> f32 {
        self.pitch_shapes()
            .get(usize::from(shape))
            .map_or(0.0, |pitch_shape| pitch_shape.cents_at(local))
    }

    /// ⭐ 写入本轨的**轨增益门**（构造期；见类型文档的两增益量表）。
    #[must_use]
    pub const fn with_track_gain(mut self, track_gain: f32) -> Self {
        self.track_gain = track_gain;
        self
    }

    /// ⭐ 原地更新本轨的**轨增益门**并同步每个已调度音符的 `gain`（控制线程增量投影用，
    /// 与全量投影逐位等价；仅在轨增益实际变化时重乘 `base_vel[vel] * track_gain`）。
    pub fn set_track_gain(&mut self, track_gain: f32) {
        self.track_gain = track_gain;
        if let Some(notes_arc) = self.notes.as_ref() {
            static BASE_VEL_GAIN: std::sync::OnceLock<[f32; 128]> = std::sync::OnceLock::new();
            let base_vel = BASE_VEL_GAIN.get_or_init(|| {
                std::array::from_fn(|v| velocity_gain(u8::try_from(v).unwrap_or(127)))
            });
            let mut notes: Vec<ScheduledNote> = notes_arc.to_vec();
            for note in &mut notes {
                note.gain = if note.velocity < 128 {
                    base_vel[usize::from(note.velocity)] * track_gain
                } else {
                    velocity_gain(note.velocity) * track_gain
                };
            }
            self.notes = Some(notes.into());
        }
    }

    /// ⭐ 本轨的**轨增益门**（与力度无关：可闻门 × 推子）。
    #[must_use]
    pub const fn track_gain(&self) -> f32 {
        self.track_gain
    }

    /// ⭐ 写入本轨的**调律偏移**（构造期；见 [`Self::tune_cents`]）。
    #[must_use]
    pub const fn with_tune_cents(mut self, tune_cents: f32) -> Self {
        self.tune_cents = tune_cents;
        self
    }

    /// ⭐ 本轨的**调律偏移**（音分；`0.0` ＝ 无偏移）。
    #[must_use]
    pub const fn tune_cents(&self) -> f32 {
        self.tune_cents
    }

    /// ⭐ 本轨调律偏移的**音高比乘子**（与 `note.freq_hz` 里那一份同一份换算）。
    #[must_use]
    pub fn tune_ratio(&self) -> f32 {
        tune_ratio_from_cents(self.tune_cents)
    }

    /// 音符条数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.notes().len()
    }

    /// 是否没有音符。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.notes.is_none()
    }

    /// 只读音符切片。
    #[must_use]
    pub fn notes(&self) -> &[ScheduledNote] {
        self.notes.as_deref().unwrap_or(&[])
    }

    /// 第一个"可能仍在发声"的音符下标：`end_sample > position` 的下界。
    #[must_use]
    pub fn first_sounding_index(&self, position: u64) -> usize {
        self.notes()
            .partition_point(|note| note.end_sample <= position)
    }
}

/// 一个声部的全部状态：**已上移到 `yeban-dsp`**。
#[derive(Clone, Debug)]
struct ModalVoiceSlot {
    voice: ModalVoice,
    law_voice: ModalInstrumentVoice,
    using_law: bool,
    active: bool,
    /// 音符起音绝对帧号（用于逐音 `PitchShape` 局部时间求值）。
    start_sample: u64,
    /// `u64::MAX` = 实时按键（由 `note_off` 收 gate）；有限值 = 时间轴音符终点。
    gate_end: u64,
    /// gate 是否已经被松键/踏板**明确关闭**（实时松键时走带可能停着，`now` 不再
    gate_closed: bool,
    pitch: u8,
    /// 音符弯音/滑音形状索引（`NO_PITCH_SHAPE` = 无曲线）。
    pitch_shape: u16,
    /// 输出增益（**不含力度**；力度已在 `ModalVoice` / `ModalInstrumentVoice` 内部定激励强度）。
    gain: f32,
    quiet_frames: u32,
}

/// 每轨的模态声部池（定长 ⇒ 实时路径零分配；同时支持原始 `ModalVoice` 与 72 字节 `ModalInstrumentVoice` 立体声）。
#[derive(Clone, Debug)]
struct ModalVoicePool {
    voices: [ModalVoiceSlot; MODAL_VOICES_PER_TRACK],
    tone: Option<ModalTone>,
    sample_rate: f32,
    next: usize,
    steals: u64,
    quiet_limit: u32,
    /// 实时弯音轮偏移（音分）。
    live_bend_cents: f32,
    /// MPE 通道弯音偏移（音分）。
    mpe_bend_cents: f32,
    /// 偷音时退出的旧共振体（128 采样平滑淡出，零分配防咔哒）。
    retiring: Option<(ModalVoice, f32, u16)>,
    /// Pre-allocated retiring stereo resonator swapped in on voice steal (zero-alloc fade-out).
    retiring_law: ModalInstrumentVoice,
    retiring_law_gain: f32,
    retiring_law_rem: u16,
    /// MIDI CC11 表情增益目标（`0.0..=1.0`，缺省 `1.0`）。
    cc_expression: f32,
    /// MIDI CC11 表情增益平滑状态。
    cc_expression_smooth: f32,
    dirty: bool,
}

impl ModalVoicePool {
    fn new(sample_rate: f32) -> Self {
        let sample_rate = sanitise_sample_rate(sample_rate as u32);
        let excitation = ModalExcitation::Mallet;
        Self {
            voices: std::array::from_fn(|_| ModalVoiceSlot {
                voice: ModalVoice::idle(excitation),
                law_voice: ModalInstrumentVoice::new(),
                using_law: false,
                active: false,
                start_sample: 0,
                gate_end: u64::MAX,
                gate_closed: false,
                pitch: 0,
                pitch_shape: NO_PITCH_SHAPE,
                gain: 0.0,
                quiet_frames: 0,
            }),
            tone: None,
            sample_rate,
            next: 0,
            steals: 0,
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            quiet_limit: (sample_rate * 0.05).max(64.0) as u32,
            live_bend_cents: 0.0,
            mpe_bend_cents: 0.0,
            retiring: None,
            retiring_law: ModalInstrumentVoice::new(),
            retiring_law_gain: 0.0,
            retiring_law_rem: 0,
            cc_expression: 1.0,
            cc_expression_smooth: 1.0,
            dirty: false,
        }
    }

    fn set_live_bend_cents(&mut self, cents: f32) {
        self.live_bend_cents = if cents.is_finite() {
            cents.clamp(-4800.0, 4800.0)
        } else {
            0.0
        };
    }

    fn set_mpe_bend_cents(&mut self, cents: f32) {
        self.mpe_bend_cents = if cents.is_finite() {
            cents.clamp(-4800.0, 4800.0)
        } else {
            0.0
        };
    }

    #[inline]
    fn total_live_bend_cents(&self) -> f32 {
        (self.live_bend_cents + self.mpe_bend_cents).clamp(-4800.0, 4800.0)
    }

    fn set_cc(&mut self, cc: u8, value: u8) {
        if cc == 11 {
            self.cc_expression = (f32::from(value.min(127)) / 127.0).clamp(0.0, 1.0);
        }
    }

    const fn armed(&self) -> bool {
        self.tone.is_some()
    }

    fn set_sample_rate(&mut self, sample_rate: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate as u32);
        if (sample_rate - self.sample_rate).abs() > f32::EPSILON {
            self.sample_rate = sample_rate;
            self.silence();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                self.quiet_limit = (sample_rate * 0.05).max(64.0) as u32;
            }
        }
    }

    fn set_params(&mut self, tone: Option<ModalTone>) {
        let shape_changed = match (self.tone, tone) {
            (Some(old), Some(new)) => {
                old.model != new.model
                    || old.excitation != new.excitation
                    || old.law.is_some() != new.law.is_some()
            }
            (None, Some(_)) | (Some(_), None) => true,
            (None, None) => false,
        };
        self.tone = tone;
        if shape_changed {
            self.silence();
        }
    }

    fn silence(&mut self) {
        if !self.dirty {
            return;
        }
        for slot in &mut self.voices {
            slot.active = false;
            slot.start_sample = 0;
            slot.gate_end = u64::MAX;
            slot.gate_closed = false;
            slot.pitch_shape = NO_PITCH_SHAPE;
            slot.gain = 0.0;
            slot.quiet_frames = 0;
        }
        self.retiring = None;
        self.retiring_law_rem = 0;
        self.dirty = false;
    }

    /// Reset all track-slot state in-place without reallocating `Box<CoupledModalSlot>` (RT zero-alloc).
    fn reset_empty(&mut self, sample_rate: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate as u32);
        let excitation = ModalExcitation::Mallet;
        for slot in &mut self.voices {
            slot.voice = ModalVoice::idle(excitation);
            slot.law_voice.reset();
            slot.using_law = false;
            slot.active = false;
            slot.start_sample = 0;
            slot.gate_end = u64::MAX;
            slot.gate_closed = false;
            slot.pitch = 0;
            slot.pitch_shape = NO_PITCH_SHAPE;
            slot.gain = 0.0;
            slot.quiet_frames = 0;
        }
        self.tone = None;
        self.sample_rate = sample_rate;
        self.next = 0;
        self.steals = 0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            self.quiet_limit = (sample_rate * 0.05).max(64.0) as u32;
        }
        self.live_bend_cents = 0.0;
        self.mpe_bend_cents = 0.0;
        self.retiring = None;
        self.retiring_law.reset();
        self.retiring_law_gain = 0.0;
        self.retiring_law_rem = 0;
        self.cc_expression = 1.0;
        self.cc_expression_smooth = 1.0;
        self.dirty = false;
    }

    fn has_active(&self) -> bool {
        self.voices.iter().any(|slot| slot.active)
            || self.retiring.is_some()
            || self.retiring_law_rem > 0
    }

    fn has_live(&self) -> bool {
        self.voices
            .iter()
            .any(|slot| slot.active && slot.gate_end == u64::MAX)
    }

    fn holds(&self, pitch: u8) -> bool {
        self.voices
            .iter()
            .any(|slot| slot.active && slot.gate_end == u64::MAX && slot.pitch == pitch)
    }

    fn note_off_live(&mut self, pitch: u8, position: u64) -> bool {
        let mut released = false;
        for slot in &mut self.voices {
            if slot.active && slot.gate_end == u64::MAX && slot.pitch == pitch {
                slot.gate_end = position;
                slot.gate_closed = true;
                released = true;
            }
        }
        released
    }

    fn release_all(&mut self, pitch: u8, position: u64) -> usize {
        let mut released = 0;
        for slot in &mut self.voices {
            if slot.active && slot.pitch == pitch {
                slot.gate_end = position.min(slot.gate_end);
                slot.gate_closed = true;
                released += 1;
            }
        }
        released
    }

    fn note_on(
        &mut self,
        gate_end: u64,
        pitch: u8,
        velocity: u8,
        freq_hz: f32,
        output_gain: f32,
    ) -> bool {
        self.note_on_with_pitch(
            0,
            gate_end,
            pitch,
            velocity,
            freq_hz,
            output_gain,
            NO_PITCH_SHAPE,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn note_on_with_pitch(
        &mut self,
        start_sample: u64,
        gate_end: u64,
        pitch: u8,
        velocity: u8,
        freq_hz: f32,
        output_gain: f32,
        pitch_shape: u16,
    ) -> bool {
        let tone = some_or_return!(self.tone, false);
        if velocity == 0 || output_gain == 0.0 || !output_gain.is_finite() {
            return false;
        }
        let mut stole = false;
        let index = self
            .voices
            .iter()
            .position(|slot| !slot.active)
            .unwrap_or_else(|| {
                stole = true;
                let index = self.next % MODAL_VOICES_PER_TRACK;
                self.next = self.next.wrapping_add(1);
                self.steals = self.steals.saturating_add(1);
                index
            });
        if stole && self.voices[index].active && self.voices[index].gain != 0.0 {
            if self.voices[index].using_law {
                core::mem::swap(&mut self.retiring_law, &mut self.voices[index].law_voice);
                self.voices[index].law_voice.reset();
                self.retiring_law_gain = self.voices[index].gain;
                self.retiring_law_rem = 128;
            } else {
                self.retiring = Some((
                    self.voices[index].voice.clone(),
                    self.voices[index].gain,
                    128,
                ));
            }
        }
        let total_bend = self.total_live_bend_cents();
        let slot = &mut self.voices[index];
        if let Some(law) = tone.law {
            slot.law_voice
                .note_on_hz(self.sample_rate, &law, freq_hz, velocity);
            if total_bend != 0.0 {
                slot.law_voice.set_pitch_bend_cents(total_bend);
            }
            slot.using_law = true;
        } else {
            if slot.voice.excitation() != tone.excitation {
                slot.voice = ModalVoice::idle(tone.excitation);
            }
            slot.voice.note_on_hz(
                self.sample_rate,
                tone.model,
                freq_hz,
                velocity,
                &tone.params,
            );
            if total_bend != 0.0 {
                slot.voice.set_pitch_bend_cents(total_bend);
            }
            slot.using_law = false;
        }
        slot.active = true;
        self.dirty = true;
        slot.start_sample = start_sample;
        slot.gate_end = gate_end;
        slot.gate_closed = false;
        slot.pitch = pitch;
        slot.pitch_shape = pitch_shape;
        slot.gain = output_gain;
        slot.quiet_frames = 0;
        stole
    }

    /// 把本池的活动声部**累加**进单声道 `out`（不清零）。
    fn render(&mut self, position: u64, out: &mut [f32]) {
        self.render_with_pitch(position, out, None);
    }

    /// 把本池的活动声部**累加**进单声道 `out`（支持逐音 `PitchShape` 弯音/滑音探针与实时弯音轮）。
    fn render_with_pitch(
        &mut self,
        position: u64,
        out: &mut [f32],
        pitch_probe: Option<&dyn Fn(u16, u64) -> f32>,
    ) {
        let len = out.len();
        if len == 0 {
            return;
        }
        if let Some((mut voice, gain, mut rem)) = self.retiring.take() {
            let fade_n = usize::from(rem).min(len);
            for sample in &mut out[..fade_n] {
                let w = f32::from(rem) / 128.0;
                *sample += voice.process() * gain * w;
                rem = rem.saturating_sub(1);
            }
            if rem > 0 {
                self.retiring = Some((voice, gain, rem));
            }
        }
        if self.retiring_law_rem > 0 {
            let fade_n = usize::from(self.retiring_law_rem).min(len);
            let gain = self.retiring_law_gain;
            for sample in &mut out[..fade_n] {
                let w = f32::from(self.retiring_law_rem) / 128.0;
                let (l, r) = self.retiring_law.process_stereo();
                *sample += 0.5 * (l + r) * gain * w;
                self.retiring_law_rem = self.retiring_law_rem.saturating_sub(1);
            }
        }
        let block_end = position.saturating_add(len as u64);
        let live_bend = self.total_live_bend_cents();
        for slot in &mut self.voices {
            if !slot.active {
                continue;
            }
            let split = if slot.gate_closed || position >= slot.gate_end {
                0
            } else if block_end > slot.gate_end {
                (slot.gate_end - position) as usize
            } else {
                len
            };
            let active_probe = pitch_probe.filter(|_| slot.pitch_shape != NO_PITCH_SHAPE);
            if slot.using_law {
                if active_probe.is_none() {
                    slot.law_voice.set_pitch_bend_cents(live_bend);
                }
                for (i, sample) in out[..split].iter_mut().enumerate() {
                    if let Some(probe) = active_probe {
                        let local = position
                            .saturating_add(i as u64)
                            .saturating_sub(slot.start_sample);
                        slot.law_voice
                            .set_pitch_bend_cents(probe(slot.pitch_shape, local) + live_bend);
                    }
                    let (l, r) = slot.law_voice.process_stereo();
                    *sample += 0.5 * (l + r) * slot.gain;
                }
                if split < len {
                    slot.law_voice.note_off();
                    let mut tail_max = 0.0_f32;
                    for (offset, sample) in out[split..].iter_mut().enumerate() {
                        let i = split + offset;
                        if let Some(probe) = active_probe {
                            let local = position
                                .saturating_add(i as u64)
                                .saturating_sub(slot.start_sample);
                            slot.law_voice
                                .set_pitch_bend_cents(probe(slot.pitch_shape, local) + live_bend);
                        }
                        let (l, r) = slot.law_voice.process_stereo();
                        let m = 0.5 * (l + r) * slot.gain;
                        tail_max = tail_max.max(m.abs());
                        *sample += m;
                    }
                    let tail_frames = (len - split) as u32;
                    if tail_max < 1e-6 {
                        slot.quiet_frames = slot.quiet_frames.saturating_add(tail_frames);
                        if slot.quiet_frames >= self.quiet_limit {
                            slot.active = false;
                            slot.gain = 0.0;
                        }
                    } else {
                        slot.quiet_frames = 0;
                    }
                }
            } else {
                if active_probe.is_none() {
                    slot.voice.set_pitch_bend_cents(live_bend);
                }
                if split > 0 {
                    if let Some(probe) = active_probe {
                        for (i, sample) in out[..split].iter_mut().enumerate() {
                            let local = position
                                .saturating_add(i as u64)
                                .saturating_sub(slot.start_sample);
                            slot.voice
                                .set_pitch_bend_cents(probe(slot.pitch_shape, local) + live_bend);
                            *sample += slot.voice.process() * slot.gain;
                        }
                    } else {
                        slot.voice.process_block_add(&mut out[..split], slot.gain);
                    }
                }
                if split < len {
                    slot.voice.note_off();
                    let tail_max = if let Some(probe) = active_probe {
                        let mut tmax = 0.0_f32;
                        for (offset, sample) in out[split..].iter_mut().enumerate() {
                            let i = split + offset;
                            let local = position
                                .saturating_add(i as u64)
                                .saturating_sub(slot.start_sample);
                            slot.voice
                                .set_pitch_bend_cents(probe(slot.pitch_shape, local) + live_bend);
                            let m = slot.voice.process() * slot.gain;
                            tmax = tmax.max(m.abs());
                            *sample += m;
                        }
                        tmax
                    } else {
                        slot.voice.process_block_add(&mut out[split..], slot.gain)
                    };
                    let tail_frames = (len - split) as u32;
                    if tail_max < 1e-6 {
                        slot.quiet_frames = slot.quiet_frames.saturating_add(tail_frames);
                        if slot.quiet_frames >= self.quiet_limit {
                            slot.active = false;
                            slot.gain = 0.0;
                        }
                    } else {
                        slot.quiet_frames = 0;
                    }
                }
            }
        }
        if (self.cc_expression - 1.0).abs() > 1e-5 || (self.cc_expression_smooth - 1.0).abs() > 1e-5
        {
            let alpha = 1.0 - libm::expf(-1.0 / (0.005 * self.sample_rate).max(1.0));
            let target = self.cc_expression;
            let mut smooth = self.cc_expression_smooth;
            for sample in out.iter_mut() {
                smooth += (target - smooth) * alpha;
                *sample *= smooth;
            }
            self.cc_expression_smooth = smooth;
        }
    }

    /// 原生立体声渲染（支持逐音 `PitchShape` 弯音/滑音探针与实时弯音轮）。
    fn render_stereo_with_pitch(
        &mut self,
        position: u64,
        out_l: &mut [f32],
        out_r: &mut [f32],
        pitch_probe: Option<&dyn Fn(u16, u64) -> f32>,
    ) {
        let len = out_l.len().min(out_r.len());
        if len == 0 {
            return;
        }
        if let Some((mut voice, gain, mut rem)) = self.retiring.take() {
            let fade_n = usize::from(rem).min(len);
            for i in 0..fade_n {
                let w = f32::from(rem) / 128.0;
                let s = voice.process() * gain * w;
                out_l[i] += s;
                out_r[i] += s;
                rem = rem.saturating_sub(1);
            }
            if rem > 0 {
                self.retiring = Some((voice, gain, rem));
            }
        }
        if self.retiring_law_rem > 0 {
            let fade_n = usize::from(self.retiring_law_rem).min(len);
            let gain = self.retiring_law_gain;
            for i in 0..fade_n {
                let w = f32::from(self.retiring_law_rem) / 128.0;
                let (l, r) = self.retiring_law.process_stereo();
                out_l[i] += l * gain * w;
                out_r[i] += r * gain * w;
                self.retiring_law_rem = self.retiring_law_rem.saturating_sub(1);
            }
        }
        let block_end = position.saturating_add(len as u64);
        let live_bend = self.total_live_bend_cents();
        for slot in &mut self.voices {
            if !slot.active {
                continue;
            }
            let split = if slot.gate_closed || position >= slot.gate_end {
                0
            } else if block_end > slot.gate_end {
                (slot.gate_end - position) as usize
            } else {
                len
            };
            let active_probe = pitch_probe.filter(|_| slot.pitch_shape != NO_PITCH_SHAPE);
            if slot.using_law {
                if active_probe.is_none() {
                    slot.law_voice.set_pitch_bend_cents(live_bend);
                }
                for i in 0..split {
                    if let Some(probe) = active_probe {
                        let local = position
                            .saturating_add(i as u64)
                            .saturating_sub(slot.start_sample);
                        slot.law_voice
                            .set_pitch_bend_cents(probe(slot.pitch_shape, local) + live_bend);
                    }
                    let (l, r) = slot.law_voice.process_stereo();
                    out_l[i] += l * slot.gain;
                    out_r[i] += r * slot.gain;
                }
                if split < len {
                    slot.law_voice.note_off();
                    let mut tail_max = 0.0_f32;
                    for i in split..len {
                        if let Some(probe) = active_probe {
                            let local = position
                                .saturating_add(i as u64)
                                .saturating_sub(slot.start_sample);
                            slot.law_voice
                                .set_pitch_bend_cents(probe(slot.pitch_shape, local) + live_bend);
                        }
                        let (l, r) = slot.law_voice.process_stereo();
                        let sl = l * slot.gain;
                        let sr = r * slot.gain;
                        tail_max = tail_max.max(sl.abs()).max(sr.abs());
                        out_l[i] += sl;
                        out_r[i] += sr;
                    }
                    let tail_frames = (len - split) as u32;
                    if tail_max < 1e-6 {
                        slot.quiet_frames = slot.quiet_frames.saturating_add(tail_frames);
                        if slot.quiet_frames >= self.quiet_limit {
                            slot.active = false;
                            slot.gain = 0.0;
                        }
                    } else {
                        slot.quiet_frames = 0;
                    }
                }
            } else {
                if active_probe.is_none() {
                    slot.voice.set_pitch_bend_cents(live_bend);
                }
                for i in 0..split {
                    if let Some(probe) = active_probe {
                        let local = position
                            .saturating_add(i as u64)
                            .saturating_sub(slot.start_sample);
                        slot.voice
                            .set_pitch_bend_cents(probe(slot.pitch_shape, local) + live_bend);
                    }
                    let s = slot.voice.process() * slot.gain;
                    out_l[i] += s;
                    out_r[i] += s;
                }
                if split < len {
                    slot.voice.note_off();
                    let mut tail_max = 0.0_f32;
                    for i in split..len {
                        if let Some(probe) = active_probe {
                            let local = position
                                .saturating_add(i as u64)
                                .saturating_sub(slot.start_sample);
                            slot.voice
                                .set_pitch_bend_cents(probe(slot.pitch_shape, local) + live_bend);
                        }
                        let s = slot.voice.process() * slot.gain;
                        tail_max = tail_max.max(s.abs());
                        out_l[i] += s;
                        out_r[i] += s;
                    }
                    let tail_frames = (len - split) as u32;
                    if tail_max < 1e-6 {
                        slot.quiet_frames = slot.quiet_frames.saturating_add(tail_frames);
                        if slot.quiet_frames >= self.quiet_limit {
                            slot.active = false;
                            slot.gain = 0.0;
                        }
                    } else {
                        slot.quiet_frames = 0;
                    }
                }
            }
        }
        if (self.cc_expression - 1.0).abs() > 1e-5 || (self.cc_expression_smooth - 1.0).abs() > 1e-5
        {
            let alpha = 1.0 - libm::expf(-1.0 / (0.005 * self.sample_rate).max(1.0));
            let target = self.cc_expression;
            let mut smooth = self.cc_expression_smooth;
            for i in 0..len {
                smooth += (target - smooth) * alpha;
                out_l[i] *= smooth;
                out_r[i] *= smooth;
            }
            self.cc_expression_smooth = smooth;
        }
    }
}

/// 一个轨道槽：身份 + 游标 + 本轨音色参数 + **DSP 器件实例**（每轨一台合成器）。
/// 单通道 MPE 实时表达状态（定长 Copy，零分配）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MpeChannelState {
    /// 弯音半音偏移（默认 `0.0`）。
    pub pitch_bend_semitones: f32,
    /// 通道压力 / 触后（`0.0..=1.0`）。
    pub pressure: f32,
    /// CC74 滑音 / 音色表达（`0.0..=1.0`）。
    pub slide: f32,
}

/// 每轨的民族拉弦/竹管单音连奏物理建模通道（定长零分配，原生立体声，支持连奏滑音与定时释音）。
#[derive(Debug)]
struct FolkVoiceChannel {
    sample_rate: f32,
    tone: Option<FolkTone>,
    voice: FolkVoice,
    current_pitch: Option<u8>,
    start_sample: u64,
    end_sample: u64,
    pitch_shape: u16,
    live_bend_cents: f32,
    mpe_bend_cents: f32,
    output_gain: f32,
    live: bool,
}

impl FolkVoiceChannel {
    fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            tone: None,
            voice: FolkVoice::new(),
            current_pitch: None,
            start_sample: 0,
            end_sample: 0,
            pitch_shape: NO_PITCH_SHAPE,
            live_bend_cents: 0.0,
            mpe_bend_cents: 0.0,
            output_gain: 1.0,
            live: false,
        }
    }

    fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        if let Some(tone) = self.tone
            && self.voice.is_active()
        {
            self.voice.configure(sample_rate, &tone.law);
        }
    }

    fn set_params(&mut self, tone: Option<FolkTone>) {
        if tone.is_none() {
            self.silence();
        } else if let Some(t) = tone
            && self.voice.is_active()
        {
            self.voice.configure(self.sample_rate, &t.law);
        }
        self.tone = tone;
    }

    const fn armed(&self) -> bool {
        self.tone.is_some()
    }

    fn has_active(&self) -> bool {
        self.voice.is_active()
    }

    fn has_live(&self) -> bool {
        self.live && self.voice.is_active()
    }

    fn holds(&self, pitch: u8) -> bool {
        self.live && self.current_pitch == Some(pitch) && self.voice.is_active()
    }

    fn silence(&mut self) {
        self.voice.reset();
        self.current_pitch = None;
        self.start_sample = 0;
        self.end_sample = 0;
        self.pitch_shape = NO_PITCH_SHAPE;
        self.live = false;
    }

    /// 槽位重绑/静音时的零堆分配原地复位（保留 `FolkVoice` 内部预分配缓冲）。
    fn reset_empty(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        self.tone = None;
        self.voice.reset();
        self.current_pitch = None;
        self.start_sample = 0;
        self.end_sample = 0;
        self.pitch_shape = NO_PITCH_SHAPE;
        self.live_bend_cents = 0.0;
        self.mpe_bend_cents = 0.0;
        self.output_gain = 1.0;
        self.live = false;
    }

    /// 实时响应 MIDI CC（CC1 揉弦 / CC5 滑音时长 / CC11 表达力度 / CC20 技法开关 / CC68 连奏踏板）。
    fn set_cc(&mut self, cc: u8, value: u8) {
        self.voice.set_midi_cc(cc, value);
    }

    /// 设置实时弯音轮偏移（音分）。
    fn set_live_bend_cents(&mut self, cents: f32) {
        self.live_bend_cents = if cents.is_finite() {
            cents.clamp(-4800.0, 4800.0)
        } else {
            0.0
        };
        self.voice
            .set_pitch_bend_cents(self.total_live_bend_cents());
    }

    /// 设置 MPE 通道弯音偏移（音分）。
    fn set_mpe_bend_cents(&mut self, cents: f32) {
        self.mpe_bend_cents = if cents.is_finite() {
            cents.clamp(-4800.0, 4800.0)
        } else {
            0.0
        };
        self.voice
            .set_pitch_bend_cents(self.total_live_bend_cents());
    }

    #[inline]
    fn total_live_bend_cents(&self) -> f32 {
        (self.live_bend_cents + self.mpe_bend_cents).clamp(-4800.0, 4800.0)
    }

    /// 处理低八度键位切换（`C0..=F0`，MIDI `12..=17`）：返回 `true` 表示该音符已作为演奏技法键位消费。
    fn handle_keyswitch(&mut self, pitch: u8, velocity: u8) -> bool {
        if !(12..=17).contains(&pitch) {
            return false;
        }
        let v_norm = f32::from(velocity.clamp(1, 127)) / 127.0;
        let grace_ms = (135.0 - 65.0 * v_norm).clamp(62.0, 140.0);
        match pitch {
            12 => self.voice.clear_pending_ornament(), // C0: 正常演奏 / 清除预置装饰
            13 => self.voice.set_grace_slide(-2.0, grace_ms), // C#0: 上垫指滑音 / 绰音
            14 => self.voice.set_grace_slide(2.0, grace_ms * 0.92), // D0: 下倚音 / 注音
            15 => self
                .voice
                .set_grace_slide(-3.0, (grace_ms * 1.18).min(175.0)), // D#0: 宽垫指滑音 / 宽绰音
            16 => self
                .voice
                .trigger_finger_tap(if velocity >= 100 { 3.0 } else { 2.0 }, 46.0), // E0: 实时打音 / 掐起
            17 => self.voice.trigger_tail_turn(-1.6, 200.0), // F0: 实时句尾回滑音 / 退复
            _ => {}
        }
        true
    }

    fn note_on(
        &mut self,
        end_sample: u64,
        pitch: u8,
        velocity: u8,
        freq_hz: f32,
        output_gain: f32,
    ) {
        self.note_on_with_pitch(
            0,
            end_sample,
            pitch,
            velocity,
            freq_hz,
            output_gain,
            NO_PITCH_SHAPE,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn note_on_with_pitch(
        &mut self,
        start_sample: u64,
        end_sample: u64,
        pitch: u8,
        velocity: u8,
        freq_hz: f32,
        output_gain: f32,
        pitch_shape: u16,
    ) {
        let Some(tone) = self.tone else {
            return;
        };
        if velocity == 0 || output_gain <= 0.0 || !freq_hz.is_finite() {
            return;
        }
        if self.handle_keyswitch(pitch, velocity) {
            return;
        }
        let legato = self.voice.is_active();
        // 重置上一音可能残留的逐音弯音偏移（保留实时弯音轮/MPE）。
        self.voice
            .set_pitch_bend_cents(self.total_live_bend_cents());
        self.voice
            .note_on_hz(self.sample_rate, &tone.law, freq_hz, velocity, legato);
        self.current_pitch = Some(pitch);
        self.start_sample = start_sample;
        self.end_sample = end_sample;
        self.pitch_shape = pitch_shape;
        self.output_gain = output_gain;
        self.live = end_sample == u64::MAX;
    }

    fn note_off_live(&mut self, pitch: u8) -> bool {
        if self.live && self.current_pitch == Some(pitch) && self.voice.is_active() {
            self.voice.note_off();
            self.live = false;
            return true;
        }
        false
    }

    #[cfg(test)]
    fn render_stereo(&mut self, position: u64, out_l: &mut [f32], out_r: &mut [f32]) {
        self.render_stereo_with_pitch(position, out_l, out_r, None);
    }

    fn render_stereo_with_pitch(
        &mut self,
        position: u64,
        out_l: &mut [f32],
        out_r: &mut [f32],
        pitch_probe: Option<&dyn Fn(u16, u64) -> f32>,
    ) {
        let n = out_l.len().min(out_r.len());
        if !self.voice.is_active() {
            out_l[..n].fill(0.0);
            out_r[..n].fill(0.0);
            return;
        }
        let active_probe = pitch_probe.filter(|_| self.pitch_shape != NO_PITCH_SHAPE);
        if active_probe.is_none() {
            self.voice
                .set_pitch_bend_cents(self.total_live_bend_cents());
        }
        for i in 0..n {
            if let Some(probe) = active_probe {
                let local = position
                    .saturating_add(i as u64)
                    .saturating_sub(self.start_sample);
                self.voice.set_pitch_bend_cents(
                    probe(self.pitch_shape, local) + self.total_live_bend_cents(),
                );
            }
            if !self.live
                && self.end_sample != u64::MAX
                && position.saturating_add(i as u64) >= self.end_sample
            {
                self.voice.note_off();
            }
            let (l, r) = self.voice.process_stereo();
            out_l[i] = l * self.output_gain;
            out_r[i] = r * self.output_gain;
        }
    }

    fn render(&mut self, position: u64, out: &mut [f32]) {
        self.render_with_pitch(position, out, None);
    }

    fn render_with_pitch(
        &mut self,
        position: u64,
        out: &mut [f32],
        pitch_probe: Option<&dyn Fn(u16, u64) -> f32>,
    ) {
        if !self.voice.is_active() {
            out.fill(0.0);
            return;
        }
        let active_probe = pitch_probe.filter(|_| self.pitch_shape != NO_PITCH_SHAPE);
        if active_probe.is_none() {
            self.voice
                .set_pitch_bend_cents(self.total_live_bend_cents());
        }
        for (i, sample) in out.iter_mut().enumerate() {
            if let Some(probe) = active_probe {
                let local = position
                    .saturating_add(i as u64)
                    .saturating_sub(self.start_sample);
                self.voice.set_pitch_bend_cents(
                    probe(self.pitch_shape, local) + self.total_live_bend_cents(),
                );
            }
            if !self.live
                && self.end_sample != u64::MAX
                && position.saturating_add(i as u64) >= self.end_sample
            {
                self.voice.note_off();
            }
            let (l, r) = self.voice.process_stereo();
            *sample = 0.5 * (l + r) * self.output_gain;
        }
    }
}

#[derive(Debug)]
struct TrackSlot {
    /// 是否已被某条轨道占用（占用后**不释放**：轨道身份与槽位一一绑定，
    assigned: bool,
    /// 本快照里是否存在（不存在 ⇒ 不渲染）。
    present: bool,
    id: EntityId,
    /// 下一个待触发音符的下标（只增不减 ⇒ 绝不重复触发）。
    cursor: usize,
    /// 本轨的音色参数（**构造期**从快照投影进来；渲染路径只读）。
    tone: ToneParams,
    /// 本轨的合成器器件：定长声部池 + 本轨音色（**实时侧唯一的状态拥有者**）。
    synth: PolySynth<VOICES_PER_TRACK>,
    /// 模态乐器声部池（`modal_model` / `modal_preset` 为识别键的音源；优先级在鼓机/SFZ 之后、复音之前）。
    modal: ModalVoicePool,
    /// 民族拉弦/竹管连续激励物理建模通道（`folk_preset` 为识别键，原生立体声）。
    folk: FolkVoiceChannel,
    /// 合成器立体声母带级整形链（仅在 `tone.synth_stage()` 为 `Some` 时启用，零分配）。
    synth_stage: SynthTimbreStage,
    /// ⭐ **与力度无关**的增益门（可闻门 × 推子）⇒ 活音符的
    gain_scale: f32,
    /// ⭐ **本轨的 SFZ 声部池**（`[SfzVoice; 16]`，定长全 `Copy`）。
    sfz: SfzVoicePool,
    /// 停止态实时试听推进的本地帧时钟（`Seek`/空闲时对齐到 `SynthEngine::position`，
    live_position: u64,
    /// 停止态存在由实时 `NoteOn` 触发的 SFZ 试听声部（与时间轴回放尾巴隔离）。
    live_sfz: bool,
    /// 停止态存在由实时 `NoteOn` 触发的鼓机试听击音（与时间轴回放尾巴隔离）。
    live_drum: bool,
    /// ⭐ **实时 CC64 的踏板状态**（T-FIX-274）。
    pedal_down: bool,
    /// 每轨实时 MIDI CC（0..=127）状态表（零分配定长数组）。
    cc_values: [u8; 128],
    /// 每轨 16 通道 MPE 实时表达状态（零分配）。
    mpe_channels: [MpeChannelState; 16],
    /// ⭐ 踏板踩下期间**已经松开**的键（T-FIX-274）：踏板抬起时逐个 `note_off`。
    pedal_pending: [bool; 128],
}

impl TrackSlot {
    /// 空槽（`EntityId::default()` 是 nil，`assigned = false` 时无意义）。
    fn empty(sample_rate: u32) -> Self {
        Self {
            assigned: false,
            present: false,
            id: EntityId::default(),
            cursor: 0,
            tone: ToneParams::bypass(),
            synth: PolySynth::new(sample_rate),
            modal: ModalVoicePool::new(sanitise_sample_rate(sample_rate)),
            folk: FolkVoiceChannel::new(sanitise_sample_rate(sample_rate)),
            synth_stage: SynthTimbreStage::new(),
            gain_scale: 0.0,
            sfz: SfzVoicePool::new(sanitise_sample_rate(sample_rate)),
            live_position: 0,
            live_sfz: false,
            live_drum: false,
            pedal_down: false,
            cc_values: {
                let mut cc = [0u8; 128];
                cc[7] = 127;
                cc[11] = 127;
                cc
            },
            mpe_channels: [MpeChannelState::default(); 16],
            pedal_pending: [false; 128],
        }
    }

    /// 原地清空槽位（零堆分配、零释放，供实时线程槽位重绑与 A/B 试听分支复用）。
    fn reset_empty(&mut self, sample_rate: u32) {
        let sr = sanitise_sample_rate(sample_rate);
        self.assigned = false;
        self.present = false;
        self.id = EntityId::default();
        self.cursor = 0;
        self.tone = ToneParams::bypass();
        self.synth = PolySynth::new(sample_rate);
        self.modal.reset_empty(sr);
        self.folk.reset_empty(sr);
        self.synth_stage = SynthTimbreStage::new();
        self.gain_scale = 0.0;
        self.sfz = SfzVoicePool::new(sr);
        self.live_position = 0;
        self.live_sfz = false;
        self.live_drum = false;
        self.pedal_down = false;
        self.cc_values = [0u8; 128];
        self.cc_values[7] = 127;
        self.cc_values[11] = 127;
        self.mpe_channels = [MpeChannelState::default(); 16];
        self.pedal_pending = [false; 128];
    }
}

/// 合成器跨槽统计的一次性汇总（单趟只扫已分配槽 `0..assigned_len`，避免每量子 8 趟全表扫 1024 槽）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SynthStatsSummary {
    pub(crate) voice_steals: u64,
    pub(crate) poly_notes_triggered: u64,
    pub(crate) poly_active_voices: u64,
    pub(crate) drum_triggers: u64,
    pub(crate) drum_voice_steals: u64,
    pub(crate) drum_hat_chokes: u64,
    pub(crate) drum_sounding_slot_frames: u64,
    pub(crate) drum_active_slots: u64,
}

static ENGINE_WAVE_TABLES: std::sync::OnceLock<std::sync::Arc<PolySynthTables>> =
    std::sync::OnceLock::new();

fn shared_engine_wave_tables() -> std::sync::Arc<PolySynthTables> {
    std::sync::Arc::clone(ENGINE_WAVE_TABLES.get_or_init(|| {
        let wave_recipes = ENGINE_WAVE_RECIPES.map(|(_, recipe)| recipe);
        std::sync::Arc::new(PolySynthTables::from_recipes(&wave_recipes))
    }))
}

/// 合成器：静态预分配声部池 + 可推进的播放头（**实时侧状态的全部**）。
pub struct SynthEngine {
    /// 波形库（进程级只读共享，零重复构建）。
    tables: std::sync::Arc<PolySynthTables>,
    /// 当前采样率（快照边界更新）。
    sample_rate: f32,
    /// 窃取淡出帧数（默认 3 ms ⇒ @48k = 144 帧）。
    steal_fade_frames: u32,
    /// 播放头（绝对样本位置）。
    position: u64,
    /// **声部槽表**（容量 = 构造期传入的 `track_slots`，见 [`DEFAULT_TRACK_SLOTS`]）。
    slots: Box<[TrackSlot]>,
    /// 已分配轨道槽的高水位（严格单调递增：`slots[i].assigned == (i < assigned_len)`）。
    assigned_len: usize,
    /// 与 `slots` 平行、紧凑存放的轨身份表（每项 16 字节，查槽不跨 20KB `TrackSlot` 步幅）。
    slot_ids: Box<[EntityId]>,
    /// 预分配开放寻址索引表（`u16::MAX` = 空槽，长度 2^k ≥ 2×capacity；RT 零分配 O(1) 查槽）。
    slot_index_table: Box<[u16]>,
    /// 逐轨顺序渲染时的 O(1) 槽位游标提示（命中率接近 100%，未命中回退 O(1) 哈希索引）。
    last_slot_hint: usize,
    /// 是否曾经武装或触发过任意鼓机槽（`false` 时 5 项鼓机统计恒为 0，零缓存行触碰）。
    has_ever_armed_drum: bool,
    track_drops: u64,
    notes_triggered: u64,
    /// **每槽一台鼓机**（`line/engine-drums`）。下标与 [`Self::slots`] 同源。
    drums: Box<[DrumMachine<DRUM_SLOTS>]>,
    /// 每槽的**鼓机投影**（`None` = 本槽的音源是复音合成器）。
    drum_slots: Box<[Option<(EntityId, DrumsParams)>]>,
    /// 累计的**鼓击触发数**（每触发一次 [`DrumMachine::trigger`] 记 1）。
    drum_hits: u64,
    /// ⭐ 每槽**最近一次** [`Self::render_track`] 里**武装的音源数**（`0` = 还没渲染过）。
    armed_sources: Box<[u8]>,
    /// `begin_snapshot` 的**音色投影暂存**（容量 = `track_slots`，构造期分配一次）。
    wanted_tones: Box<[(EntityId, ToneParams)]>,
    /// `begin_snapshot` 的**鼓机投影暂存**（与 [`Self::wanted_tones`] 同一条纪律）。
    wanted_drums: Box<[Option<(EntityId, DrumsParams)>]>,
    /// 构造时**请求**的轨道槽数（与 [`Self::slots`] 的长度对照，用来看是否被钳过）。
    requested_track_slots: usize,
    /// ⭐ **lane 组槽表**（逐件处理，期 5）：与轨槽平行的一套声部/鼓机/SFZ 池，
    group_slots: Box<[TrackSlot]>,
    /// 已绑定 lane 组槽的高水位（严格单调递增：`group_keys[i].is_some() == (i < group_assigned_len)`）。
    group_assigned_len: usize,
    /// 每组槽一台鼓机（与 [`Self::drums`] 同一条尺寸纪律）。
    group_drums: Box<[DrumMachine<DRUM_SLOTS>]>,
    /// 每组槽的鼓机投影（`Some((轨, 参数))`；与 [`Self::drum_slots`] 同口径）。
    group_drum_slots: Box<[Option<(EntityId, DrumsParams)>]>,
    /// 每组槽的武装音源数读数（与 [`Self::armed_sources`] 同口径）。
    group_armed_sources: Box<[u8]>,
    /// 每组槽的**绑定**：`Some((轨, 组首键))` = 本槽服务于哪条轨的哪个组。
    group_keys: Box<[Option<(EntityId, u8)>]>,
    /// 累计因组槽容量不足而没装上的组数（武装时计数，⛔ 不静默）。
    group_drops: u64,
    /// ⭐ **最近一条实时弯音事件**（轨 ＋ 7 位轮值；本单新增）。
    live_bend: Option<(EntityId, u8)>,
}

impl SynthEngine {
    /// 构造：按**默认**轨道槽数（[`DEFAULT_TRACK_SLOTS`] = 1024）建好波形库与各槽器件。
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        Self::with_track_slots(sample_rate, DEFAULT_TRACK_SLOTS)
    }

    /// 构造：按**指定**轨道槽数建好波形库与各槽器件（**允许分配**：这一步在打开设备前）。
    #[must_use]
    pub fn with_track_slots(sample_rate: u32, track_slots: usize) -> Self {
        Self::with_track_and_group_slots(sample_rate, track_slots, MAX_LANE_GROUP_SLOTS)
    }

    /// 构造：同时指定轨道槽数与 lane 组槽数（离线单轨源传 `group_slots = 0`，免去 256 组槽 ~6 MB 冗余分配）。
    #[must_use]
    pub fn with_track_and_group_slots(
        sample_rate: u32,
        track_slots: usize,
        group_slots: usize,
    ) -> Self {
        let sample_rate_f32 = sanitise_sample_rate(sample_rate);
        let capacity = track_slots.clamp(MIN_TRACK_SLOTS, MAX_TRACK_SLOTS);
        let group_capacity = group_slots.min(MAX_LANE_GROUP_SLOTS);
        let index_table_len = (capacity.saturating_mul(2)).next_power_of_two().max(16);
        Self {
            tables: shared_engine_wave_tables(),
            sample_rate: sample_rate_f32,
            steal_fade_frames: steal_fade_frames_for(sample_rate_f32),
            position: 0,
            slots: (0..capacity)
                .map(|_| TrackSlot::empty(sample_rate))
                .collect(),
            assigned_len: 0,
            slot_ids: vec![EntityId::default(); capacity].into_boxed_slice(),
            slot_index_table: vec![u16::MAX; index_table_len].into_boxed_slice(),
            last_slot_hint: 0,
            has_ever_armed_drum: false,
            track_drops: 0,
            notes_triggered: 0,
            drums: vec![DrumMachine::new(sample_rate); capacity].into_boxed_slice(),
            drum_slots: vec![None; capacity].into_boxed_slice(),
            drum_hits: 0,
            armed_sources: vec![0; capacity].into_boxed_slice(),
            wanted_tones: vec![(EntityId::default(), ToneParams::bypass()); capacity]
                .into_boxed_slice(),
            wanted_drums: vec![None; capacity].into_boxed_slice(),
            requested_track_slots: track_slots,
            group_slots: (0..group_capacity)
                .map(|_| TrackSlot::empty(sample_rate))
                .collect(),
            group_assigned_len: 0,
            group_drums: vec![DrumMachine::new(sample_rate); group_capacity].into_boxed_slice(),
            group_drum_slots: vec![None; group_capacity].into_boxed_slice(),
            group_armed_sources: vec![0; group_capacity].into_boxed_slice(),
            group_keys: vec![None; group_capacity].into_boxed_slice(),
            group_drops: 0,
            live_bend: None,
        }
    }

    /// ⭐ **设最近一条实时弯音**（轨 ＋ 7 位轮值；本单新增）。
    pub fn set_live_pitch_bend(&mut self, track: EntityId, wheel: u8) {
        self.live_bend = Some((track, wheel & 0x7F));
    }

    /// 当前实时弯音读数（诊断用）。
    #[must_use]
    pub const fn live_pitch_bend(&self) -> Option<(EntityId, u8)> {
        self.live_bend
    }

    /// 本引擎**实际**的轨道槽数（构造期确定，运行期不变）。
    #[must_use]
    pub fn track_slots(&self) -> usize {
        self.slots.len()
    }

    /// 构造时**请求**的轨道槽数（可能被钳过，见 [`Self::with_track_slots`]）。
    #[must_use]
    pub const fn requested_track_slots(&self) -> usize {
        self.requested_track_slots
    }

    /// 当前播放头（绝对样本位置）。
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.position
    }

    /// 当前采样率 (Hz)。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 池满时的**软窃取**次数：每次窃取都给被终止声部套上 3 ms 淡出
    #[must_use]
    pub fn voice_steals(&self) -> u64 {
        self.slots[..self.assigned_len]
            .iter()
            .fold(0u64, |total, slot| {
                total.saturating_add(slot.synth.voice_steals())
            })
    }

    /// ⭐ 因 **SFZ 声部池满**（> [`SFZ_VOICES_PER_TRACK`](crate::sfz_instrument::SFZ_VOICES_PER_TRACK)
    #[must_use]
    pub fn sfz_voice_drops(&self) -> u64 {
        self.slots[..self.assigned_len]
            .iter()
            .fold(0u64, |total, slot| total.saturating_add(slot.sfz.dropped()))
    }

    /// ⭐ 因 **SFZ 声部池满**而**窃取**（换掉别人）的声部数（**累计**；各槽之和）。
    #[must_use]
    pub fn sfz_voice_steals(&self) -> u64 {
        self.slots[..self.assigned_len]
            .iter()
            .fold(0u64, |total, slot| total.saturating_add(slot.sfz.stolen()))
    }

    /// Enable unlimited offline SFZ polyphony overflow on all track slots
    /// (zero effect on real-time audio callback paths; ISS-MY6XTCI6-65645A).
    pub fn enable_offline_sfz_overflow(&mut self) {
        for slot in &mut self.slots {
            slot.sfz.set_offline_overflow(true);
        }
    }

    /// ⭐ 某轨 SFZ 声部的**瞬时**占用（**量规**：可升可降）；`None` = 引擎里没有这条轨的槽。
    #[must_use]
    pub fn sfz_active_voices(&self, track: EntityId) -> Option<usize> {
        self.reserved_slot_index(track)
            .map(|index| self.slots[index].sfz.active_count())
    }

    /// ⭐ **本槽最近一次渲染里武装的音源数**（`0..=3`；`None` = 该槽还没渲染过）。
    #[must_use]
    pub fn armed_sources(&self, track: EntityId) -> Option<usize> {
        let index = self.slot_index(track)?;
        match self.armed_sources[index] {
            0 => None,
            armed => Some(usize::from(armed)),
        }
    }

    /// ⭐ 本槽**被分派次序忽略**的音源件数 ＝ [`Self::armed_sources`] `− 1`
    #[must_use]
    pub fn ignored_sources(&self, track: EntityId) -> Option<usize> {
        self.armed_sources(track).map(|armed| armed - 1)
    }

    /// 当前窃取淡出帧数（默认 3 ms × 采样率）。
    #[must_use]
    pub const fn steal_fade_frames(&self) -> u32 {
        self.steal_fade_frames
    }

    /// 覆盖窃取淡出帧数（**判据/注入用**；0 = 硬窃取）。
    pub fn reserve_track_slot(&mut self, sample_rate: u32, track: EntityId) {
        if self.reserved_slot_index(track).is_some() {
            return;
        }
        if self.assigned_len < self.slots.len() {
            let index = self.assigned_len;
            self.slots[index].reset_empty(sample_rate);
            self.slots[index]
                .synth
                .set_steal_fade_frames(self.steal_fade_frames);
            self.slots[index]
                .sfz
                .set_steal_fade_frames(self.steal_fade_frames);
            self.slots[index].assigned = true;
            self.slots[index].id = track;
            self.slots[index].live_position = self.position;
            self.slot_ids[index] = track;
            self.insert_slot_index(track, index);
            self.assigned_len += 1;
        }
    }

    /// 某轨的 SFZ 总线构造次数（`None` ＝ 还没有该轨的槽）。
    #[must_use]
    pub fn sfz_bus_builds(&self, track: EntityId) -> Option<u64> {
        self.reserved_slot_index(track)
            .map(|index| self.slots[index].sfz.bus_builds())
    }

    #[inline]
    fn slot_hash_bucket(track: EntityId, mask: usize) -> usize {
        let raw = track.0.0;
        let mixed = (raw as u64) ^ ((raw >> 64) as u64);
        ((mixed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as usize) & mask
    }

    #[inline]
    fn insert_slot_index(&mut self, track: EntityId, index: usize) {
        let mask = self.slot_index_table.len() - 1;
        let mut bucket = Self::slot_hash_bucket(track, mask);
        loop {
            let entry = self.slot_index_table[bucket];
            if entry == u16::MAX {
                self.slot_index_table[bucket] = index as u16;
                return;
            }
            bucket = (bucket + 1) & mask;
        }
    }

    /// O(1) 开放寻址查槽（不看 `present`，零堆分配）。
    #[inline]
    fn reserved_slot_index(&self, track: EntityId) -> Option<usize> {
        if self.assigned_len == 0 {
            return None;
        }
        let mask = self.slot_index_table.len() - 1;
        let mut bucket = Self::slot_hash_bucket(track, mask);
        loop {
            let entry = self.slot_index_table[bucket];
            if entry == u16::MAX {
                return None;
            }
            let idx = usize::from(entry);
            if self.slot_ids[idx] == track {
                return Some(idx);
            }
            bucket = (bucket + 1) & mask;
        }
    }

    /// ⭐ 控制线程预热某轨的 SFZ 效果总线（`ADR-0077` D5/D8）。
    pub fn warm_sfz_buses(&mut self, track: EntityId, plan: &PreparedSfz, frames: usize) {
        if let Some(index) = self.reserved_slot_index(track) {
            self.slots[index].sfz.warm_buses(plan, frames);
        }
    }

    /// 覆盖窃取淡出帧数（**判据/注入用**；`0` ＝ 硬窃取）。
    pub fn set_steal_fade_frames(&mut self, frames: u32) {
        self.steal_fade_frames = frames;
        for slot in &mut self.slots[..self.assigned_len] {
            slot.synth.set_steal_fade_frames(frames);
            slot.sfz.set_steal_fade_frames(frames);
        }
    }

    /// **离线/控制侧的武装入口**：从快照把工程里的乐器装进合成器。
    pub fn arm_from_snapshot(&mut self, snapshot: &EngineSnapshot) -> Result<(), SnapshotError> {
        Self::validate_snapshot(snapshot)?;
        let master = snapshot.master();
        self.begin_snapshot(
            snapshot.sample_rate(),
            snapshot.tracks().keys().filter(|id| **id != master),
            snapshot.tones().iter().filter(|(id, _)| **id != master),
            snapshot.drums().iter().filter(|(id, _)| **id != master),
        );
        self.align_cursors(snapshot.schedules().iter().filter(|(id, _)| **id != master));
        self.set_track_gain_scales(snapshot);
        self.arm_lane_from_snapshot(snapshot);
        Ok(())
    }

    /// 校验快照是否具备可武装的主总线/轨道结构（零堆分配，与 [`Self::arm_from_snapshot`] 错误口径一致）。
    pub fn validate_snapshot(snapshot: &EngineSnapshot) -> Result<(), SnapshotError> {
        if snapshot.tracks().is_empty()
            && snapshot.tones().is_empty()
            && snapshot.drums().is_empty()
            && snapshot.sfz().is_empty()
        {
            return Err(SnapshotError::NoMasterBus);
        }
        Ok(())
    }

    /// ⭐ **lane 组武装**（逐件处理，期 5）：把快照的 lane 组表装进组槽。
    pub fn arm_lane_from_snapshot(&mut self, snapshot: &EngineSnapshot) {
        let master = snapshot.master();
        self.arm_lane_groups(
            snapshot.sample_rate(),
            snapshot.lane_chains().iter().flat_map(|(track, groups)| {
                groups.iter().map(move |group| (*track, group.first_key()))
            }),
            snapshot.tones().iter().filter(|(id, _)| **id != master),
            snapshot.drums().iter().filter(|(id, _)| **id != master),
        );
        self.align_group_cursors(snapshot.lane_group_schedules());
        self.set_group_gain_scales(snapshot);
    }

    /// **单轨武装**：只把 `track` 一条轨投影进槽位（离线逐轨源用）。
    pub fn arm_track_from_snapshot(
        &mut self,
        snapshot: &EngineSnapshot,
        track: EntityId,
    ) -> Result<(), SnapshotError> {
        Self::validate_snapshot(snapshot)?;
        let armable = track != snapshot.master() && snapshot.tracks().contains_key(&track);
        let tracks = armable.then_some(&track).into_iter();
        let tones = armable
            .then(|| snapshot.tones().get(&track))
            .flatten()
            .map(|tone| (&track, tone));
        let drums = armable
            .then(|| snapshot.drums().get(&track))
            .flatten()
            .map(|params| (&track, params));
        self.begin_snapshot(snapshot.sample_rate(), tracks, tones, drums);
        let schedules = armable
            .then(|| snapshot.schedules().get(&track))
            .flatten()
            .map(|schedule| (&track, schedule));
        self.align_cursors(schedules);
        self.set_track_gain_scales(snapshot);
        Ok(())
    }

    /// ⭐ 把每条轨"与力度无关"的增益门投影进槽位（**快照边界**调用，遵循 SIP 路由可闻性）。
    pub fn set_track_gain_scales(&mut self, snapshot: &EngineSnapshot) {
        self.set_track_gain_scales_with_mode(snapshot, crate::mixer::SoloMode::Sip);
    }

    /// 按指定独奏监听模式（SIP / PFL / AFL）投影每条轨的主输出增益门。
    pub fn set_track_gain_scales_with_mode(
        &mut self,
        snapshot: &EngineSnapshot,
        solo_mode: crate::mixer::SoloMode,
    ) {
        for slot in &mut self.slots[..self.assigned_len] {
            slot.gain_scale = snapshot.tracks().get(&slot.id).map_or(0.0, |params| {
                let audible = match solo_mode {
                    crate::mixer::SoloMode::Sip => snapshot.is_track_audible(&slot.id),
                    crate::mixer::SoloMode::Pfl | crate::mixer::SoloMode::Afl => !params.is_muted(),
                };
                if audible {
                    track_gain(params.volume_db())
                } else {
                    0.0
                }
            });
        }
    }

    /// ⭐ 组槽的增益门（期 5）：与 [`Self::set_track_gain_scales`] 同一算子，
    pub fn set_group_gain_scales(&mut self, snapshot: &EngineSnapshot) {
        self.set_group_gain_scales_with_mode(snapshot, crate::mixer::SoloMode::Sip);
    }

    /// 按指定独奏监听模式（SIP / PFL / AFL）投影组槽的主输出增益门。
    pub fn set_group_gain_scales_with_mode(
        &mut self,
        snapshot: &EngineSnapshot,
        solo_mode: crate::mixer::SoloMode,
    ) {
        if self.group_assigned_len == 0 {
            return;
        }
        for slot in &mut self.group_slots[..self.group_assigned_len] {
            slot.gain_scale = snapshot.tracks().get(&slot.id).map_or(0.0, |params| {
                let audible = match solo_mode {
                    crate::mixer::SoloMode::Sip => snapshot.is_track_audible(&slot.id),
                    crate::mixer::SoloMode::Pfl | crate::mixer::SoloMode::Afl => !params.is_muted(),
                };
                if audible {
                    track_gain(params.volume_db())
                } else {
                    0.0
                }
            });
        }
    }

    /// ⭐ **推一个活音符**（环事件 `EngineEvent::NoteOn` 的落地）。
    pub fn note_on(&mut self, track: EntityId, pitch: u8, velocity: u8) -> bool {
        self.note_on_with_sources(track, pitch, velocity, None, None, true)
    }

    /// ⭐ **CC 跨门限直接触发**（T-FIX-2006224）：实时与离线共用的引擎入口。
    #[allow(clippy::too_many_arguments)]
    pub fn trigger_cc(
        &mut self,
        track: EntityId,
        plan: &PreparedSfz,
        controller: u8,
        old: u8,
        new: u8,
        cc: Option<&dyn Fn(u8) -> u8>,
        running: bool,
    ) -> usize {
        let index = some_or_return!(self.slot_index(track), 0);
        if !self.slots[index].present {
            return 0;
        }
        if !running && !self.has_live_source_at(index) {
            self.slots[index].live_position = self.position;
        }
        let start_clock = if running {
            self.position
        } else {
            self.slots[index].live_position
        };
        let created = self.slots[index].sfz.trigger_cc(
            plan,
            controller,
            old,
            new,
            start_clock,
            u64::MAX,
            self.slots[index].gain_scale,
            cc,
        );
        if created > 0 {
            self.slots[index].live_sfz = true;
            self.notes_triggered = self
                .notes_triggered
                .saturating_add(u64::try_from(created).unwrap_or(u64::MAX));
        }
        created
    }

    /// ⭐ **松一个活音符**（环事件 `EngineEvent::NoteOff` 的落地）。
    pub fn note_off(&mut self, track: EntityId, pitch: u8) -> bool {
        self.note_off_with_sources(track, pitch, None, true)
    }

    /// 按轨主音源次序（鼓机 ＞ SFZ ＞ 复音）触发实时试听 `NoteOn`（零分配、零锁、零 I/O）。
    pub fn note_on_with_sources(
        &mut self,
        track: EntityId,
        pitch: u8,
        velocity: u8,
        sfz: Option<&PreparedSfz>,
        cc: Option<&dyn Fn(u8) -> u8>,
        running: bool,
    ) -> bool {
        let index = some_or_return!(self.slot_index(track), false);
        if !self.slots[index].present {
            return false;
        }
        if !running && !self.has_live_source_at(index) {
            self.slots[index].live_position = self.position;
        }
        let start_clock = if running {
            self.position
        } else {
            self.slots[index].live_position
        };

        if let Some((_, params)) = self.drum_slots[index] {
            self.slots[index].sfz.silence();
            self.slots[index].live_sfz = false;
            if let Some(voice) = params.notes().voice_for(pitch) {
                let gain = velocity_gain(velocity) * self.slots[index].gain_scale;
                let before_steals = self.drums[index].voice_steals();
                self.drums[index].trigger(DrumHit::new(voice, start_clock, gain));
                self.slots[index].live_drum = true;
                self.drum_hits = self.drum_hits.saturating_add(1);
                self.notes_triggered = self.notes_triggered.saturating_add(1);
                return self.drums[index].voice_steals() > before_steals;
            }
            return false;
        }

        if let Some(plan) = sfz {
            let mut held = 0u32;
            for voice in self.slots[index].sfz.voices() {
                if voice.is_active() && voice.end_sample() > start_clock {
                    held = held.saturating_add(1);
                }
            }
            self.slots[index].sfz.set_held_notes(Some(held));
            let before_steals = self.slots[index].sfz.stolen();
            let created = self.slots[index].sfz.trigger_note_with_pitch(
                plan,
                pitch,
                velocity,
                start_clock,
                u64::MAX,
                self.slots[index].gain_scale,
                cc,
                NO_PITCH_SHAPE,
                0.0,
            );
            if created > 0 {
                self.slots[index].live_sfz = true;
                self.notes_triggered = self
                    .notes_triggered
                    .saturating_add(u64::try_from(created).unwrap_or(u64::MAX));
            }
            return self.slots[index].sfz.stolen() > before_steals;
        }

        let freq_hz = yeban_dsp::math::note_to_hz(f32::from(pitch));
        if self.slots[index].folk.armed() {
            self.slots[index].pedal_pending[usize::from(pitch)] = false;
            self.slots[index].folk.note_on(
                u64::MAX,
                pitch,
                velocity,
                freq_hz,
                self.slots[index].gain_scale,
            );
            if velocity > 0 && self.slots[index].gain_scale > 0.0 {
                self.notes_triggered = self.notes_triggered.saturating_add(1);
            }
            return false;
        }
        if self.slots[index].modal.armed() {
            self.slots[index].pedal_pending[usize::from(pitch)] = false;
            let retriggered = self.slots[index].modal.note_off_live(pitch, self.position);
            let stole = self.slots[index].modal.note_on(
                u64::MAX,
                pitch,
                velocity,
                freq_hz,
                self.slots[index].gain_scale,
            );
            if velocity > 0 && self.slots[index].gain_scale > 0.0 {
                self.notes_triggered = self.notes_triggered.saturating_add(1);
            }
            return stole || retriggered;
        }
        self.slots[index].pedal_pending[usize::from(pitch)] = false;
        let pool_full = self.slots[index].synth.active_voices() >= VOICES_PER_TRACK;
        let retriggered = self.slots[index].synth.note_off_live(freq_hz) > 0;
        let gain = velocity_gain(velocity) * self.slots[index].gain_scale;
        self.slots[index].synth.note_on(
            NoteEvent::new(self.position, u64::MAX, freq_hz, gain),
            &self.tables,
        );
        pool_full || retriggered
    }

    /// 按轨主音源次序释放由实时试听触发的 `NoteOff`（零分配、零锁、零 I/O）。
    pub fn note_off_with_sources(
        &mut self,
        track: EntityId,
        pitch: u8,
        sfz: Option<&PreparedSfz>,
        running: bool,
    ) -> bool {
        let index = some_or_return!(self.slot_index(track), false);
        let mut released = false;
        let freq_hz = yeban_dsp::math::note_to_hz(f32::from(pitch));
        if self.slots[index].pedal_down {
            if self.slots[index].folk.holds(pitch)
                || self.slots[index].modal.holds(pitch)
                || self.slots[index].synth.holds(freq_hz)
            {
                self.slots[index].pedal_pending[usize::from(pitch)] = true;
                released = true;
            }
        } else if self.slots[index].folk.note_off_live(pitch)
            || self.slots[index].modal.note_off_live(pitch, self.position)
            || self.slots[index].synth.note_off_live(freq_hz) > 0
        {
            released = true;
            self.slots[index].pedal_pending[usize::from(pitch)] = false;
        }
        if let Some((_, params)) = self.drum_slots[index] {
            if self.slots[index].live_drum && params.notes().voice_for(pitch).is_some() {
                released = true;
            }
            return released;
        }
        if let Some(plan) = sfz {
            let off_clock = if running {
                self.position
            } else {
                self.slots[index].live_position
            };
            let pedal_down = self.slots[index].sfz.pedal_down();
            if pedal_down {
                if self.slots[index]
                    .sfz
                    .voices()
                    .iter()
                    .any(|voice| voice.is_active() && voice.note() == pitch)
                {
                    released = true;
                }
                self.slots[index].sfz.mark_sustained(pitch);
            } else if self.slots[index].sfz.release_note(plan, pitch, off_clock) {
                released = true;
            }
            let created = self.slots[index].sfz.trigger_release(
                plan,
                pitch,
                off_clock,
                self.slots[index].gain_scale,
                None,
            );
            if created > 0 {
                released = true;
                self.slots[index].live_sfz = true;
                self.notes_triggered = self
                    .notes_triggered
                    .saturating_add(u64::try_from(created).unwrap_or(u64::MAX));
            }
        }
        released
    }

    /// 实时写入指定轨的 MIDI CC（`0..=127`，零分配）：CC64 同步驱动延音踏板，
    /// 其余 CC 写入轨状态表供合成/监听使用。
    pub fn set_track_cc(
        &mut self,
        track: EntityId,
        cc: u8,
        value: f32,
        sfz: Option<&PreparedSfz>,
    ) -> bool {
        if !value.is_finite() {
            return false;
        }
        let cc_idx = usize::from(cc & 0x7F);
        let quantized = value.clamp(0.0, 127.0).round() as u8;
        let Some(index) = self.slot_index(track) else {
            return false;
        };
        self.slots[index].cc_values[cc_idx] = quantized;
        if self.slots[index].folk.armed() {
            self.slots[index].folk.set_cc(cc_idx as u8, quantized);
        } else if self.slots[index].modal.armed() {
            self.slots[index].modal.set_cc(cc_idx as u8, quantized);
        } else if sfz.is_none() && self.drum_slots[index].is_none() {
            self.slots[index].synth.set_midi_cc(cc_idx as u8, quantized);
        }
        if cc_idx == 64 {
            let _ = self.set_sustain_pedal(track, quantized >= 64, sfz);
        }
        true
    }

    /// 读取指定轨当前实时 MIDI CC 值（`0..=127`）。
    #[must_use]
    pub fn track_cc(&self, track: EntityId, cc: u8) -> Option<u8> {
        let index = self.slot_index(track)?;
        Some(self.slots[index].cc_values[usize::from(cc & 0x7F)])
    }

    /// 写入指定轨某 MPE 通道的实时多维表达（零分配），同时同步更新轨弯音与 CC74。
    pub fn set_mpe_expression(
        &mut self,
        track: EntityId,
        channel: u8,
        pitch_bend_semitones: f32,
        pressure: f32,
        slide: f32,
    ) -> bool {
        let Some(index) = self.slot_index(track) else {
            return false;
        };
        let ch = usize::from(channel & 0x0F);
        let bend = if pitch_bend_semitones.is_finite() {
            pitch_bend_semitones.clamp(-48.0, 48.0)
        } else {
            0.0
        };
        let press = if pressure.is_finite() {
            pressure.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let sl = if slide.is_finite() {
            slide.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.slots[index].mpe_channels[ch] = MpeChannelState {
            pitch_bend_semitones: bend,
            pressure: press,
            slide: sl,
        };
        let cc74 = (sl * 127.0).round() as u8;
        let cc11 = (press * 127.0).round() as u8;
        self.slots[index].cc_values[74] = cc74;
        self.slots[index].cc_values[11] = cc11;
        if self.slots[index].folk.armed() {
            self.slots[index].folk.set_cc(11, cc11);
            self.slots[index].folk.set_cc(74, cc74);
            self.slots[index].folk.set_mpe_bend_cents(bend * 100.0);
        }
        if self.slots[index].modal.armed() {
            self.slots[index].modal.set_mpe_bend_cents(bend * 100.0);
        }
        self.slots[index]
            .synth
            .set_mpe_channel(channel, bend * 100.0, press, sl);
        true
    }

    /// 读取指定轨某 MPE 通道的当前表达状态。
    #[must_use]
    pub fn mpe_expression(&self, track: EntityId, channel: u8) -> Option<MpeChannelState> {
        let index = self.slot_index(track)?;
        Some(self.slots[index].mpe_channels[usize::from(channel & 0x0F)])
    }

    /// ⭐ **延音踏板（CC64）**（本片）：设状态，并在 **down → up** 时放掉被踏板挂住的键。
    pub fn set_sustain_pedal(
        &mut self,
        track: EntityId,
        down: bool,
        sfz: Option<&PreparedSfz>,
    ) -> usize {
        let index = some_or_return!(self.slot_index(track), 0);
        let pool_released = self.slots[index].sfz.set_pedal(down);
        let was_down = self.slots[index].pedal_down;
        self.slots[index].pedal_down = down;
        if down || !(was_down || pool_released) {
            return 0;
        }
        for pitch in 0..128u8 {
            if !self.slots[index].pedal_pending[usize::from(pitch)] {
                continue;
            }
            self.slots[index].pedal_pending[usize::from(pitch)] = false;
            let freq_hz = yeban_dsp::math::note_to_hz(f32::from(pitch));
            self.slots[index].synth.release_all(freq_hz);
            self.slots[index].modal.release_all(pitch, self.position);
        }
        let now = self.position;
        let mut created = 0usize;
        for pitch in 0..128u8 {
            if !self.slots[index].sfz.sustained(pitch) {
                continue;
            }
            if let Some(plan) = sfz {
                let _ = self.slots[index].sfz.release_note(plan, pitch, now);
                created += self.slots[index].sfz.trigger_pedal_up(
                    plan,
                    pitch,
                    now,
                    self.slots[index].gain_scale,
                    None,
                );
            }
            self.slots[index].sfz.clear_sustained(pitch);
        }
        if created > 0 {
            self.slots[index].live_sfz = true;
            self.notes_triggered = self
                .notes_triggered
                .saturating_add(u64::try_from(created).unwrap_or(u64::MAX));
        }
        created
    }
    /// ⭐ **是否已经有轨道占过槽位**（⭐ 即"⭐ 本运行时至少武装过一次快照"）。
    #[must_use]
    pub const fn has_armed_tracks(&self) -> bool {
        self.assigned_len > 0
    }

    /// 单趟汇总全部跨槽统计（`EngineRuntime::stats` 热路径专用，只扫 `0..assigned_len`）。
    #[must_use]
    pub(crate) fn stats_summary(&self) -> SynthStatsSummary {
        let mut summary = SynthStatsSummary::default();
        for slot in &self.slots[..self.assigned_len] {
            summary.voice_steals = summary
                .voice_steals
                .saturating_add(slot.synth.voice_steals());
            summary.poly_notes_triggered = summary
                .poly_notes_triggered
                .saturating_add(slot.synth.notes_triggered());
            summary.poly_active_voices = summary
                .poly_active_voices
                .saturating_add(slot.synth.active_voices() as u64);
        }
        if self.has_ever_armed_drum {
            for machine in &self.drums[..self.assigned_len] {
                summary.drum_triggers = summary.drum_triggers.saturating_add(machine.triggers());
                summary.drum_voice_steals = summary
                    .drum_voice_steals
                    .saturating_add(machine.voice_steals());
                summary.drum_hat_chokes =
                    summary.drum_hat_chokes.saturating_add(machine.hat_chokes());
                summary.drum_sounding_slot_frames = summary
                    .drum_sounding_slot_frames
                    .saturating_add(machine.sounding_slot_frames());
                summary.drum_active_slots = summary
                    .drum_active_slots
                    .saturating_add(machine.active_slots() as u64);
            }
        }
        summary
    }

    /// 因 [`MAX_TRACK_SLOTS`] 耗尽而未获槽位的轨道次数。
    #[must_use]
    pub const fn track_drops(&self) -> u64 {
        self.track_drops
    }

    /// 累计触发过的音符数。
    #[must_use]
    pub const fn notes_triggered(&self) -> u64 {
        self.notes_triggered
    }

    /// **复音合成器器件自己**累计接收的触发数（各槽之和；单位：次；0 = 从没触发）。
    #[must_use]
    pub fn poly_notes_triggered(&self) -> u64 {
        self.slots[..self.assigned_len]
            .iter()
            .fold(0u64, |total, slot| {
                total.saturating_add(slot.synth.notes_triggered())
            })
    }

    /// **复音合成器此刻占用着的声部数**（各槽之和；单位：声部；0 = 一个都没有）。
    #[must_use]
    pub fn poly_active_voices(&self) -> u64 {
        self.slots[..self.assigned_len]
            .iter()
            .fold(0u64, |total, slot| {
                total.saturating_add(slot.synth.active_voices() as u64)
            })
    }

    /// 累计的**鼓击触发数**（覆盖度读数：> 0 才说明鼓机真的在打鼓）。
    #[must_use]
    pub const fn drum_hits(&self) -> u64 {
        self.drum_hits
    }

    /// 鼓机器件**自己**累计接收的触发数（各槽之和；单位：次）。
    #[must_use]
    pub fn drum_triggers(&self) -> u64 {
        if !self.has_ever_armed_drum {
            return 0;
        }
        self.drums[..self.assigned_len]
            .iter()
            .fold(0u64, |total, machine| {
                total.saturating_add(machine.triggers())
            })
    }

    /// 鼓机**声部池**累计的窃取次数（各槽之和；单位：次）。
    #[must_use]
    pub fn drum_voice_steals(&self) -> u64 {
        if !self.has_ever_armed_drum {
            return 0;
        }
        self.drums[..self.assigned_len]
            .iter()
            .fold(0u64, |total, machine| {
                total.saturating_add(machine.voice_steals())
            })
    }

    /// 累计的**闭镲 choke 开镲**次数（各槽之和；单位：次）。
    #[must_use]
    pub fn drum_hat_chokes(&self) -> u64 {
        if !self.has_ever_armed_drum {
            return 0;
        }
        self.drums[..self.assigned_len]
            .iter()
            .fold(0u64, |total, machine| {
                total.saturating_add(machine.hat_chokes())
            })
    }

    /// 累计的**发声槽位帧**（各槽之和；单位：槽位×帧）。
    #[must_use]
    pub fn drum_sounding_slot_frames(&self) -> u64 {
        if !self.has_ever_armed_drum {
            return 0;
        }
        self.drums[..self.assigned_len]
            .iter()
            .fold(0u64, |total, machine| {
                total.saturating_add(machine.sounding_slot_frames())
            })
    }

    /// **鼓机此刻占用着的槽位数**（各槽之和；单位：槽位；0 = 一件鼓都不在响）。
    #[must_use]
    pub fn drum_active_slots(&self) -> u64 {
        if !self.has_ever_armed_drum {
            return 0;
        }
        self.drums[..self.assigned_len]
            .iter()
            .fold(0u64, |total, machine| {
                total.saturating_add(machine.active_slots() as u64)
            })
    }

    /// 本快照武装为**鼓机音源**的槽位数。
    #[must_use]
    pub fn armed_drum_slots(&self) -> usize {
        if !self.has_ever_armed_drum {
            return 0;
        }
        self.drum_slots[..self.assigned_len]
            .iter()
            .filter(|slot| slot.is_some())
            .count()
    }

    /// 某轨的鼓机投影（`None` = 本轨的音源是复音合成器）。
    #[must_use]
    pub fn drum_params(&self, track: EntityId) -> Option<DrumsParams> {
        self.slot_index(track)
            .and_then(|index| self.drum_slots[index])
            .map(|(_, params)| params)
    }

    /// 轨道身份 → 槽位下标（`None` = 该轨没有占槽或不在本快照里）。
    #[inline]
    #[must_use]
    fn slot_index(&self, track: EntityId) -> Option<usize> {
        self.reserved_slot_index(track)
            .filter(|&index| self.slots[index].present)
    }

    /// 某轨**武装进去的**音色参数（`None` = 该轨没有占槽或不在本快照里）。
    #[must_use]
    pub fn tone_params(&self, track: EntityId) -> Option<ToneParams> {
        self.slot_index(track).map(|index| self.slots[index].tone)
    }

    /// 常量切片成员检查（供 const fn 与 yeban_model::articulation 单一真相源对齐）。
    #[must_use]
    const fn cc_slice_contains(slice: &[u8], controller: u8) -> bool {
        let mut i = 0;
        while i < slice.len() {
            if slice[i] == controller {
                return true;
            }
            i += 1;
        }
        false
    }

    /// 判断 MIDI CC 控制器编号是否被民族物理建模乐器（`yeban-folk`）原生消费。
    #[must_use]
    pub const fn is_folk_supported_midi_cc(controller: u8) -> bool {
        Self::cc_slice_contains(
            yeban_model::articulation::FOLK_SUPPORTED_MIDI_CCS,
            controller,
        )
    }

    /// 判断 MIDI CC 控制器编号是否被模态物理建模乐器（`yeban-modal`）原生消费。
    #[must_use]
    pub const fn is_modal_supported_midi_cc(controller: u8) -> bool {
        Self::cc_slice_contains(
            yeban_model::articulation::MODAL_SUPPORTED_MIDI_CCS,
            controller,
        )
    }

    /// 判断 MIDI CC 控制器编号是否被内置复音合成器（`PolySynth`）原生消费。
    #[must_use]
    pub const fn is_polysynth_supported_midi_cc(controller: u8) -> bool {
        Self::cc_slice_contains(
            yeban_model::articulation::POLYSYNTH_SUPPORTED_MIDI_CCS,
            controller,
        )
    }

    /// 判断内置乐器参数名是否支持离线逐块自动化（大小写不敏感）。
    #[must_use]
    pub fn is_automatable_instrument_param(name: &str) -> bool {
        let normalized = name.trim();
        normalized.eq_ignore_ascii_case("cutoff_hz")
            || normalized.eq_ignore_ascii_case("resonance")
            || normalized.eq_ignore_ascii_case("drive")
    }

    /// 逐块更新指定轨道槽的内置乐器滤波参数（零分配，保留在响声部滤波器状态）。
    /// 参数值合法且目标槽位存在时返回 `true`。
    pub fn set_track_tone_param(&mut self, track: EntityId, param_name: &str, value: f32) -> bool {
        if !value.is_finite() {
            return false;
        }
        let Some(index) = self.slot_index(track) else {
            return false;
        };
        let slot = &mut self.slots[index];
        let normalized = param_name.trim();
        if normalized.eq_ignore_ascii_case("cutoff_hz") {
            let clamped = value.clamp(20.0, TONE_BYPASS_CUTOFF_HZ);
            slot.tone.cutoff_hz = clamped;
            if clamped < TONE_BYPASS_CUTOFF_HZ {
                slot.tone.bypass = false;
            }
        } else if normalized.eq_ignore_ascii_case("resonance") {
            let clamped = value.clamp(0.0, 1.0);
            slot.tone.resonance = clamped;
            if clamped > 0.0 {
                slot.tone.bypass = false;
            }
        } else if normalized.eq_ignore_ascii_case("drive") {
            let clamped = value.clamp(0.0, 1.0);
            slot.tone.drive = clamped;
            if clamped > 0.0 {
                slot.tone.bypass = false;
            }
        } else {
            return false;
        }
        slot.synth
            .set_filter_live(slot.tone.cutoff_hz, slot.tone.resonance, slot.tone.drive);
        true
    }

    /// ⭐ **实时踏板的读数**（T-FIX-274）：`(踏板是否踩下, 被踏板挂起的键数)`。
    #[must_use]
    pub fn debug_pedal_state(&self, track: EntityId) -> Option<(bool, usize)> {
        self.slot_index(track).map(|index| {
            (
                self.slots[index].pedal_down,
                self.slots[index]
                    .pedal_pending
                    .iter()
                    .filter(|pending| **pending)
                    .count(),
            )
        })
    }

    /// 声部池的诊断转储（**仅 debug 构建**；`tests/` 判据用来定位"为什么没有窃取"）。
    #[cfg(debug_assertions)]
    #[must_use]
    pub fn debug_voice_state(&self, track: EntityId) -> Vec<(bool, u64, AdsrStage, u32)> {
        self.slots
            .iter()
            .find(|slot| slot.assigned && slot.id == track)
            .map(|slot| {
                (0..slot.synth.voices())
                    .filter_map(|index| slot.synth.debug_voice(index))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 当前活跃声部数（**仅 debug 构建**；判据用来做"池真的满了"的覆盖度自检）。
    #[cfg(debug_assertions)]
    #[must_use]
    pub fn debug_active_voices(&self, track: EntityId) -> usize {
        self.slots
            .iter()
            .find(|slot| slot.assigned && slot.id == track)
            .map_or(0, |slot| slot.synth.active_voices())
    }

    /// ⭐ **只读取值器**（⛔ 不改行为、⛔ 不加字段、⛔ 不进逐样本路径）：某个
    #[must_use]
    pub fn debug_gain_for(&self, track: EntityId, pitch: u8) -> Option<f32> {
        let index = self.slot_index(track)?;
        let freq_hz = yeban_dsp::math::note_to_hz(f32::from(pitch));
        self.slots[index].synth.debug_gain_for_freq(freq_hz)
    }

    /// 波形库第一张表的 mip 级数（诊断用）。
    #[must_use]
    pub fn table_levels(&self) -> usize {
        self.tables.level_count(0)
    }

    /// 波形库的张数（诊断用；恒等于 [`ENGINE_WAVE_RECIPES`] 的长度）。
    #[must_use]
    pub fn table_count(&self) -> usize {
        self.tables.len()
    }

    /// 波形库第 `table` 张表的**名字**（越界下标钳到最后一张，与器件同口径）。
    #[must_use]
    pub fn table_name(&self, table: usize) -> &'static str {
        let last = ENGINE_WAVE_RECIPES.len().saturating_sub(1);
        ENGINE_WAVE_RECIPES[table.min(last)].0
    }

    /// 跳到某个绝对样本位置（走带 seek 的接入点；当前只有测试与离线渲染用）。
    pub fn seek(&mut self, position: u64) {
        self.position = position;
        for slot in &mut self.slots[..self.assigned_len] {
            slot.synth.reset();
            slot.sfz.silence();
            slot.modal.silence();
            slot.folk.silence();
            slot.pedal_down = false;
            slot.pedal_pending = [false; 128];
            slot.live_position = position;
            slot.live_sfz = false;
            slot.live_drum = false;
        }
        if self.has_ever_armed_drum {
            for machine in &mut self.drums[..self.assigned_len] {
                machine.reset();
            }
        }
    }

    fn has_live_source_at(&self, index: usize) -> bool {
        (self.slots[index].live_sfz && self.slots[index].sfz.has_active_voices())
            || (self.slots[index].live_drum
                && self.drum_slots[index].is_some()
                && self.drums[index].active_slots() > 0)
            || self.slots[index].modal.has_live()
            || self.slots[index].folk.has_live()
    }

    /// 判断某轨是否存在由实时 `EngineEvent::NoteOn` 触发的活跃试听声部
    #[must_use]
    pub fn has_active_live_voices(&self, track: EntityId) -> bool {
        let index = some_or_return!(self.slot_index(track), false);
        has_live_poly_voice(&self.slots[index].synth) || self.has_live_source_at(index)
    }

    /// 走带停止状态下渲染某轨的实时 `EngineEvent::NoteOn` 试听声部（兼容旧签名：不含 SFZ 计划与 CC）。
    pub fn render_live_voices(&mut self, track: EntityId, out: &mut [f32]) {
        self.render_live_voices_with_sources(track, None, out, None);
    }

    /// 走带停止状态下渲染某轨的实时 `EngineEvent::NoteOn` 试听声部（支持鼓机 / SFZ / 复音）：
    pub fn render_live_voices_with_sources(
        &mut self,
        track: EntityId,
        sfz: Option<&PreparedSfz>,
        out: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
    ) {
        out.fill(0.0);
        let index = some_or_return!(self.slot_index(track));
        if !self.slots[index].present {
            return;
        }
        match self.live_bend {
            Some((bend_track, wheel)) if bend_track == track => {
                let cents = crate::bend_state::PitchWheel::synth_cents_for(wheel);
                self.slots[index].synth.set_live_bend_cents(cents);
                self.slots[index].sfz.set_pitch_wheel(Some(wheel));
                self.slots[index].folk.set_live_bend_cents(cents);
                self.slots[index].modal.set_live_bend_cents(cents);
            }
            _ => {
                self.slots[index].synth.set_live_bend_cents(0.0);
                self.slots[index].sfz.set_pitch_wheel(None);
                self.slots[index].folk.set_live_bend_cents(0.0);
                self.slots[index].modal.set_live_bend_cents(0.0);
            }
        }
        let position = self.position;
        let has_poly = has_live_poly_voice(&self.slots[index].synth);
        let has_modal = self.slots[index].modal.has_active();
        let has_folk = self.slots[index].folk.has_active();
        let is_drum = self.slots[index].live_drum && self.drum_slots[index].is_some();
        let is_sfz = self.slots[index].live_sfz && self.slots[index].sfz.has_active_voices();

        if is_drum {
            self.slots[index].modal.silence();
            self.slots[index].folk.silence();
            let live_pos = self.slots[index].live_position;
            self.drums[index].render(live_pos, out);
            self.slots[index].live_position = live_pos.saturating_add(out.len() as u64);
            if self.drums[index].active_slots() == 0 {
                self.slots[index].live_drum = false;
            }
            if has_poly {
                mix_live_poly_voices(&mut self.slots[index].synth, &self.tables, position, out);
            }
            return;
        }
        if is_sfz {
            self.slots[index].modal.silence();
            self.slots[index].folk.silence();
            if let Some(plan) = sfz {
                let live_pos = self.slots[index].live_position;
                self.slots[index]
                    .sfz
                    .render_into_with_probes(plan, live_pos, out, cc, None);
                self.slots[index].live_position = live_pos.saturating_add(out.len() as u64);
                if !self.slots[index].sfz.has_active_voices() {
                    self.slots[index].live_sfz = false;
                }
            } else {
                self.slots[index].sfz.silence();
                self.slots[index].live_sfz = false;
            }
            if has_poly {
                mix_live_poly_voices(&mut self.slots[index].synth, &self.tables, position, out);
            }
            return;
        }
        if has_poly {
            self.slots[index].synth.render(&self.tables, position, out);
        }
        if has_modal {
            self.slots[index].modal.render(position, out);
        }
        if has_folk {
            self.slots[index].folk.render(position, out);
        }
    }

    /// 播放头前进 `frames` 帧（每个渲染量子调用一次）。
    pub fn advance(&mut self, frames: usize) {
        self.position = self.position.saturating_add(frames as u64);
    }

    /// 快照边界：把轨道槽对齐到新快照的轨道集合，并校准采样率。
    pub fn begin_snapshot<'a, I, T, D>(&mut self, sample_rate: u32, tracks: I, tones: T, drums: D)
    where
        I: IntoIterator<Item = &'a EntityId>,
        T: IntoIterator<Item = (&'a EntityId, &'a ToneParams)>,
        D: IntoIterator<Item = (&'a EntityId, &'a DrumsParams)>,
    {
        let sample_rate_u32 = sample_rate;
        let sample_rate = sanitise_sample_rate(sample_rate);
        let sample_rate_changed = sample_rate != self.sample_rate;
        if sample_rate_changed {
            self.sample_rate = sample_rate;
            self.steal_fade_frames = steal_fade_frames_for(sample_rate);
        }

        let capacity = self.slots.len();
        let mut wanted_len = 0usize;
        for (id, tone) in tones {
            if wanted_len >= capacity {
                break;
            }
            self.wanted_tones[wanted_len] = (*id, *tone);
            wanted_len += 1;
        }
        let wanted_tones_slice = &mut self.wanted_tones[..wanted_len];
        if wanted_tones_slice.len() > 8 && !wanted_tones_slice.is_sorted_by_key(|(id, _)| *id) {
            wanted_tones_slice.sort_unstable_by_key(|(id, _)| *id);
        }
        let tones_sorted = wanted_tones_slice.len() > 8;

        let mut wanted_drums_len = 0usize;
        for (id, params) in drums {
            if wanted_drums_len >= capacity {
                break;
            }
            self.wanted_drums[wanted_drums_len] = Some((*id, *params));
            wanted_drums_len += 1;
        }
        let wanted_drums_slice = &mut self.wanted_drums[..wanted_drums_len];
        if wanted_drums_slice.len() > 8
            && !wanted_drums_slice.is_sorted_by_key(|item| item.map(|(id, _)| id))
        {
            wanted_drums_slice.sort_unstable_by_key(|item| item.map(|(id, _)| id));
        }
        let drums_sorted = wanted_drums_slice.len() > 8;

        for slot in &mut self.slots[..self.assigned_len] {
            slot.present = false;
        }
        for track in tracks {
            if let Some(index) = self.reserved_slot_index(*track) {
                self.slots[index].present = true;
                continue;
            }
            if self.assigned_len < capacity {
                let index = self.assigned_len;
                self.slots[index].reset_empty(sample_rate_u32);
                self.slots[index]
                    .synth
                    .set_steal_fade_frames(self.steal_fade_frames);
                self.slots[index]
                    .sfz
                    .set_steal_fade_frames(self.steal_fade_frames);
                self.slots[index].assigned = true;
                self.slots[index].present = true;
                self.slots[index].id = *track;
                self.slots[index].live_position = self.position;
                self.slot_ids[index] = *track;
                self.insert_slot_index(*track, index);
                self.assigned_len += 1;
            } else {
                self.track_drops = self.track_drops.saturating_add(1);
            }
        }

        for slot in &mut self.slots[..self.assigned_len] {
            if slot.present {
                continue;
            }
            slot.pedal_down = false;
            for pitch in 0..128u8 {
                if !slot.pedal_pending[usize::from(pitch)] {
                    continue;
                }
                slot.pedal_pending[usize::from(pitch)] = false;
                slot.synth
                    .release_all(yeban_dsp::math::note_to_hz(f32::from(pitch)));
            }
        }

        let tables: &PolySynthTables = &self.tables;
        let steal_fade_frames = self.steal_fade_frames;
        for slot in &mut self.slots[..self.assigned_len] {
            let tone = if tones_sorted {
                self.wanted_tones[..wanted_len]
                    .binary_search_by_key(&slot.id, |(id, _)| *id)
                    .ok()
                    .map(|idx| self.wanted_tones[idx].1)
            } else {
                self.wanted_tones[..wanted_len]
                    .iter()
                    .find(|(id, _)| *id == slot.id)
                    .map(|(_, tone)| *tone)
            }
            .unwrap_or_else(ToneParams::bypass);
            if sample_rate_changed {
                slot.synth.set_sample_rate(sample_rate_u32);
                slot.synth.set_steal_fade_frames(steal_fade_frames);
                slot.sfz.set_sample_rate(sample_rate);
                slot.sfz.set_steal_fade_frames(steal_fade_frames);
                slot.modal.set_sample_rate(sample_rate);
                slot.folk.set_sample_rate(sample_rate);
            }
            if sample_rate_changed || tone != slot.tone {
                let stage_changed =
                    sample_rate_changed || tone.synth_stage() != slot.tone.synth_stage();
                slot.tone = tone;
                slot.synth.set_params(tone.poly_synth_params(), tables);
                slot.modal.set_params(tone.modal());
                slot.folk.set_params(tone.folk());
                if stage_changed {
                    if let Some(genome) = tone.synth_stage() {
                        slot.synth_stage.configure(sample_rate, &genome);
                    } else {
                        slot.synth_stage.reset();
                    }
                }
            }
        }

        let Self {
            slots,
            assigned_len,
            has_ever_armed_drum,
            drums,
            drum_slots,
            wanted_drums,
            ..
        } = self;
        let wanted_drums = &wanted_drums[..wanted_drums_len];
        for index in 0..*assigned_len {
            let present_id = if slots[index].present {
                Some(slots[index].id)
            } else {
                None
            };
            let desired = present_id.and_then(|id| {
                if drums_sorted {
                    wanted_drums
                        .binary_search_by_key(&Some(id), |item| item.map(|(want, _)| want))
                        .ok()
                        .and_then(|idx| wanted_drums[idx])
                } else {
                    wanted_drums
                        .iter()
                        .flatten()
                        .find(|(want, _)| *want == id)
                        .copied()
                }
            });
            let armed = drum_slots[index];
            match desired {
                Some((track, params)) => {
                    *has_ever_armed_drum = true;
                    let same_track = armed.map(|(id, _)| id) == Some(track);
                    if !same_track {
                        drums[index].reset();
                        drums[index].set_sample_rate(sample_rate_u32);
                        slots[index].live_drum = false;
                    } else if sample_rate_changed {
                        drums[index].set_sample_rate(sample_rate_u32);
                    }
                    slots[index].sfz.silence();
                    slots[index].live_sfz = false;
                    if !same_track || armed.map(|(_, prev)| prev) != Some(params) {
                        drums[index].set_params(params.kit());
                    }
                    drum_slots[index] = Some((track, params));
                }
                None => match armed {
                    Some((id, _)) if present_id == Some(id) => {
                        drums[index].reset();
                        drum_slots[index] = None;
                        slots[index].live_drum = false;
                    }
                    Some(_) if present_id.is_none() => {}
                    Some(_) => {
                        drums[index].reset();
                        drum_slots[index] = None;
                        slots[index].live_drum = false;
                    }
                    None => drum_slots[index] = None,
                },
            }
        }
    }

    /// ⭐ **lane 组武装**（逐件处理，期 5）：快照边界把 `(轨, 组首键)` 绑定到
    pub fn arm_lane_groups<'a, G, T, D>(&mut self, sample_rate: u32, groups: G, tones: T, drums: D)
    where
        G: IntoIterator<Item = (EntityId, u8)>,
        T: IntoIterator<Item = (&'a EntityId, &'a ToneParams)>,
        D: IntoIterator<Item = (&'a EntityId, &'a DrumsParams)>,
    {
        let sample_rate_u32 = sample_rate;
        let sample_rate = sanitise_sample_rate(sample_rate);
        let sample_rate_changed = sample_rate != self.sample_rate;
        if sample_rate_changed {
            self.sample_rate = sample_rate;
            self.steal_fade_frames = steal_fade_frames_for(sample_rate);
        }

        let capacity = self.slots.len();
        let mut wanted_len = 0usize;
        for (id, tone) in tones {
            if wanted_len >= capacity {
                break;
            }
            self.wanted_tones[wanted_len] = (*id, *tone);
            wanted_len += 1;
        }
        let mut wanted_drums_len = 0usize;
        for (id, params) in drums {
            if wanted_drums_len >= capacity {
                break;
            }
            self.wanted_drums[wanted_drums_len] = Some((*id, *params));
            wanted_drums_len += 1;
        }

        for slot in &mut self.group_slots[..self.group_assigned_len] {
            slot.present = false;
        }
        for (track, first_key) in groups {
            if let Some(index) = self.group_keys[..self.group_assigned_len]
                .iter()
                .position(|binding| *binding == Some((track, first_key)))
            {
                self.group_slots[index].present = true;
                continue;
            }
            if self.group_assigned_len < self.group_keys.len() {
                let index = self.group_assigned_len;
                self.group_slots[index].reset_empty(sample_rate_u32);
                self.group_slots[index].assigned = true;
                self.group_slots[index].present = true;
                self.group_slots[index].id = track;
                self.group_slots[index].live_position = self.position;
                self.group_keys[index] = Some((track, first_key));
                self.group_drums[index].reset();
                self.group_drums[index].set_sample_rate(sample_rate_u32);
                self.group_drum_slots[index] = None;
                self.group_assigned_len += 1;
            } else {
                self.group_drops = self.group_drops.saturating_add(1);
            }
        }

        let tables: &PolySynthTables = &self.tables;
        let steal_fade_frames = self.steal_fade_frames;
        for slot in &mut self.group_slots[..self.group_assigned_len] {
            let tone = self.wanted_tones[..wanted_len]
                .iter()
                .find(|(id, _)| *id == slot.id)
                .map(|(_, tone)| *tone)
                .unwrap_or_else(ToneParams::bypass);
            if sample_rate_changed {
                slot.synth.set_sample_rate(sample_rate_u32);
                slot.synth.set_steal_fade_frames(steal_fade_frames);
                slot.sfz.set_sample_rate(sample_rate);
                slot.sfz.set_steal_fade_frames(steal_fade_frames);
                slot.modal.set_sample_rate(sample_rate);
                slot.folk.set_sample_rate(sample_rate);
            }
            if sample_rate_changed || tone != slot.tone {
                let stage_changed =
                    sample_rate_changed || tone.synth_stage() != slot.tone.synth_stage();
                slot.tone = tone;
                slot.synth.set_params(tone.poly_synth_params(), tables);
                slot.modal.set_params(tone.modal());
                slot.folk.set_params(tone.folk());
                if stage_changed {
                    if let Some(genome) = tone.synth_stage() {
                        slot.synth_stage.configure(sample_rate, &genome);
                    } else {
                        slot.synth_stage.reset();
                    }
                }
            }
        }

        let Self {
            group_slots,
            group_assigned_len,
            group_drums,
            group_drum_slots,
            group_keys,
            wanted_drums,
            ..
        } = self;
        let wanted_drums = &wanted_drums[..wanted_drums_len];
        for index in 0..*group_assigned_len {
            let Some((track, _)) = group_keys[index] else {
                continue;
            };
            let present = group_slots[index].present;
            let desired = if present {
                wanted_drums
                    .iter()
                    .flatten()
                    .find(|(want, _)| *want == track)
                    .map(|(_, params)| (track, *params))
            } else {
                None
            };
            let armed = group_drum_slots[index];
            match desired {
                Some((track, params)) => {
                    let same_track = armed.map(|(id, _)| id) == Some(track);
                    if !same_track {
                        group_drums[index].reset();
                        group_drums[index].set_sample_rate(sample_rate_u32);
                        group_slots[index].live_drum = false;
                    } else if sample_rate_changed {
                        group_drums[index].set_sample_rate(sample_rate_u32);
                    }
                    group_slots[index].sfz.silence();
                    group_slots[index].live_sfz = false;
                    if !same_track || armed.map(|(_, prev)| prev) != Some(params) {
                        group_drums[index].set_params(params.kit());
                    }
                    group_drum_slots[index] = Some((track, params));
                }
                None => match armed {
                    Some((id, _)) if present && id == track => {
                        group_drums[index].reset();
                        group_drum_slots[index] = None;
                        group_slots[index].live_drum = false;
                    }
                    Some(_) if !present => {}
                    Some(_) => {
                        group_drums[index].reset();
                        group_drum_slots[index] = None;
                        group_slots[index].live_drum = false;
                    }
                    None => group_drum_slots[index] = None,
                },
            }
        }
    }

    /// ⭐ 某条轨有几个组**在本快照里**武装好了（期 5；rt 整轨 lane 化的判据）。
    #[must_use]
    pub fn lane_groups_armed_for(&self, track: &EntityId) -> usize {
        self.group_keys[..self.group_assigned_len]
            .iter()
            .zip(self.group_slots[..self.group_assigned_len].iter())
            .filter(|(binding, slot)| slot.present && binding.is_some_and(|(id, _)| id == *track))
            .count()
    }

    /// ⭐ 某个组是否已绑定且在本快照里在场（期 5）。
    #[must_use]
    pub fn lane_group_armed(&self, track: &EntityId, first_key: u8) -> bool {
        self.group_keys[..self.group_assigned_len]
            .iter()
            .zip(self.group_slots[..self.group_assigned_len].iter())
            .any(|(binding, slot)| slot.present && *binding == Some((*track, first_key)))
    }

    /// ⭐ 累计因组槽容量不足而没装上的组数（期 5；⛔ 不静默的读数）。
    #[must_use]
    pub const fn group_drops(&self) -> u64 {
        self.group_drops
    }

    /// ⭐ 组游标校正（期 5）：与 [`Self::align_cursors`] 同纪律，只作用于组槽。
    pub fn align_group_cursors<'a, I>(&mut self, schedules: I)
    where
        I: IntoIterator<Item = ((EntityId, u8), &'a NoteSchedule)>,
    {
        if self.group_assigned_len == 0 {
            return;
        }
        let position = self.position;
        for ((track, first_key), schedule) in schedules {
            let index = some_or_continue!(
                self.group_keys[..self.group_assigned_len]
                    .iter()
                    .position(|binding| *binding == Some((track, first_key)))
            );
            let slot = &mut self.group_slots[index];
            if !slot.present {
                continue;
            }
            slot.cursor = slot.cursor.max(schedule.first_sounding_index(position));
            slot.synth.retire_finished(position);
        }
    }

    /// ⭐ 组游标重定位（期 5）：与 [`Self::realign_cursors`] 同纪律（定位专用）。
    pub fn realign_group_cursors<'a, I>(&mut self, schedules: I)
    where
        I: IntoIterator<Item = ((EntityId, u8), &'a NoteSchedule)>,
    {
        if self.group_assigned_len == 0 {
            return;
        }
        let position = self.position;
        for ((track, first_key), schedule) in schedules {
            let index = some_or_continue!(
                self.group_keys[..self.group_assigned_len]
                    .iter()
                    .position(|binding| *binding == Some((track, first_key)))
            );
            let slot = &mut self.group_slots[index];
            if !slot.present {
                continue;
            }
            slot.cursor = schedule.first_sounding_index(position);
        }
    }

    /// 快照边界处的游标校正 + 声部回收（需要调度表，故与
    pub fn align_cursors<'a, I>(&mut self, schedules: I)
    where
        I: IntoIterator<Item = (&'a EntityId, &'a NoteSchedule)>,
    {
        let position = self.position;
        for (id, schedule) in schedules {
            let index = some_or_continue!(self.slot_index(*id));
            let slot = &mut self.slots[index];
            slot.cursor = slot.cursor.max(schedule.first_sounding_index(position));
            slot.synth.retire_finished(position);
        }
    }

    /// ⭐ **定位之后把游标搬回新位置**（任务单 `#231`）。
    pub fn realign_cursors<'a, I>(&mut self, schedules: I)
    where
        I: IntoIterator<Item = (&'a EntityId, &'a NoteSchedule)>,
    {
        let position = self.position;
        for (id, schedule) in schedules {
            let index = some_or_continue!(self.slot_index(*id));
            self.slots[index].cursor = schedule.first_sounding_index(position);
        }
    }

    /// 渲染一条轨道的本量子输出（单声道、声相之前）。**实时路径**。
    pub fn render_track(
        &mut self,
        track: EntityId,
        schedule: Option<&NoteSchedule>,
        sfz: Option<&PreparedSfz>,
        out: &mut [f32],
    ) {
        self.render_track_with_cc(track, schedule, sfz, out, None);
    }

    /// ⭐ **带 MIDI CC 探针的渲染入口**（任务单 `#107`）：语义、分派次序与分配纪律
    pub fn render_track_with_cc(
        &mut self,
        track: EntityId,
        schedule: Option<&NoteSchedule>,
        sfz: Option<&PreparedSfz>,
        out: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
    ) {
        self.render_track_inner(track, schedule, sfz, out, None, cc);
    }

    /// ⭐ **分声道渲染（区域 `pan` 的落点）**：左/右两条总线各写一遍。
    pub fn render_track_stereo(
        &mut self,
        track: EntityId,
        schedule: Option<&NoteSchedule>,
        sfz: Option<&PreparedSfz>,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        self.render_track_stereo_with_cc(track, schedule, sfz, left, right, None);
    }

    /// [`Self::render_track_stereo`] ＋ CC 探针（语义同 [`Self::render_track_with_cc`]）。
    pub fn render_track_stereo_with_cc(
        &mut self,
        track: EntityId,
        schedule: Option<&NoteSchedule>,
        sfz: Option<&PreparedSfz>,
        left: &mut [f32],
        right: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
    ) {
        right.fill(0.0);
        self.render_track_inner(track, schedule, sfz, left, Some(right), cc);
    }

    /// ⭐ **lane 组的带 CC 渲染入口**（逐件处理，期 5）：与
    pub fn render_group_with_cc(
        &mut self,
        track: EntityId,
        first_key: u8,
        schedule: Option<&NoteSchedule>,
        sfz: Option<&PreparedSfz>,
        out: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
    ) {
        self.render_bank_inner(
            SlotBank::Group,
            track,
            first_key,
            schedule,
            sfz,
            out,
            None,
            cc,
        );
    }

    /// ⭐ **lane 组的分声道渲染入口**（期 5）：与
    #[allow(clippy::too_many_arguments)]
    pub fn render_group_stereo_with_cc(
        &mut self,
        track: EntityId,
        first_key: u8,
        schedule: Option<&NoteSchedule>,
        sfz: Option<&PreparedSfz>,
        left: &mut [f32],
        right: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
    ) {
        right.fill(0.0);
        self.render_bank_inner(
            SlotBank::Group,
            track,
            first_key,
            schedule,
            sfz,
            left,
            Some(right),
            cc,
        );
    }

    /// 单声道/分声道**共用的唯一一份**轨渲染体（`out_r == None` ⇒ 逐位同旧）。
    #[allow(clippy::too_many_arguments)]
    fn render_track_inner(
        &mut self,
        track: EntityId,
        schedule: Option<&NoteSchedule>,
        sfz: Option<&PreparedSfz>,
        out: &mut [f32],
        out_r: Option<&mut [f32]>,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) {
        self.render_bank_inner(SlotBank::Track, track, 0, schedule, sfz, out, out_r, cc);
    }

    /// ⭐ 轨槽 / 组槽**共用的唯一一份**渲染体（期 5）：`bank` 只决定查哪张
    #[allow(clippy::too_many_arguments)]
    fn render_bank_inner(
        &mut self,
        bank: SlotBank,
        track: EntityId,
        first_key: u8,
        schedule: Option<&NoteSchedule>,
        sfz: Option<&PreparedSfz>,
        out: &mut [f32],
        out_r: Option<&mut [f32]>,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) {
        out.fill(0.0);
        let index = match bank {
            SlotBank::Track => {
                let len = self.assigned_len;
                let next_hint = if len > 0 {
                    let h = self.last_slot_hint + 1;
                    if h < len { h } else { 0 }
                } else {
                    0
                };
                if next_hint < len && self.slot_ids[next_hint] == track {
                    self.last_slot_hint = next_hint;
                    Some(next_hint)
                } else if self.last_slot_hint < len && self.slot_ids[self.last_slot_hint] == track {
                    Some(self.last_slot_hint)
                } else {
                    let found = self.reserved_slot_index(track);
                    if let Some(i) = found {
                        self.last_slot_hint = i;
                    }
                    found
                }
            }
            SlotBank::Group => self.group_keys[..self.group_assigned_len]
                .iter()
                .position(|binding| *binding == Some((track, first_key))),
        };
        let index = some_or_return!(index);
        let present = match bank {
            SlotBank::Track => self.slots[index].present,
            SlotBank::Group => self.group_slots[index].present,
        };
        if !present {
            return;
        }

        let drum_map: Option<DrumNoteMap> = match bank {
            SlotBank::Track => self.drum_slots[index].map(|(_, params)| params.notes()),
            SlotBank::Group => self.group_drum_slots[index].map(|(_, params)| params.notes()),
        };
        let (slot, drum_machine, armed_count) = match bank {
            SlotBank::Track => (
                &mut self.slots[index],
                &mut self.drums[index],
                &mut self.armed_sources[index],
            ),
            SlotBank::Group => (
                &mut self.group_slots[index],
                &mut self.group_drums[index],
                &mut self.group_armed_sources[index],
            ),
        };
        let (dn, dd) = render_slot_core(
            slot,
            drum_machine,
            armed_count,
            drum_map,
            &self.tables,
            self.position,
            matches!(bank, SlotBank::Track),
            schedule,
            sfz,
            out,
            out_r,
            cc,
        );
        self.notes_triggered = self.notes_triggered.saturating_add(dn);
        self.drum_hits = self.drum_hits.saturating_add(dd);
    }

    /// 实时多核并行渲染一批互不依赖的轨道音源与音频片段（零堆分配、确定性归约）。
    ///
    /// 调用方须保证 `jobs` 中每条轨道的 `track` 身份互不重复，且 `out_lefts.len() >= jobs.len()`、
    /// `out_rights.len() >= jobs.len()`。波次屏障返回后才会将统计增量确定性汇总至 `self`。
    pub fn render_tracks_parallel(
        &mut self,
        jobs: &[ParallelTrackJob<'_>],
        out_lefts: &mut [[f32; crate::block::DEFAULT_BLOCK_FRAMES]],
        out_rights: &mut [[f32; crate::block::DEFAULT_BLOCK_FRAMES]],
        frames: usize,
        cc: Option<&crate::cc_state::TrackControlChangeBank>,
        pool: &crate::rt_pool::RtSubgraphPool,
    ) {
        let count = jobs
            .len()
            .min(out_lefts.len())
            .min(out_rights.len())
            .min(MAX_PARALLEL_TRACK_JOBS);
        if count == 0 || frames == 0 {
            return;
        }
        let frames = frames.min(crate::block::DEFAULT_BLOCK_FRAMES);

        // 1. 栈上解析每条任务的槽位下标并校验两两互斥（零堆分配，O(count)）。
        let mut slot_indices = [usize::MAX; MAX_PARALLEL_TRACK_JOBS];
        let mut seen_slots = [0u64; MAX_TRACK_SLOTS / 64];
        for (job_idx, job) in jobs[..count].iter().enumerate() {
            if let Some(idx) = self.reserved_slot_index(job.track)
                && self.slots[idx].present
            {
                let word = idx >> 6;
                let bit = 1u64 << (idx & 63);
                if (seen_slots[word] & bit) == 0 {
                    seen_slots[word] |= bit;
                    slot_indices[job_idx] = idx;
                }
            }
        }

        let mut note_deltas = [0u64; MAX_PARALLEL_TRACK_JOBS];
        let mut drum_deltas = [0u64; MAX_PARALLEL_TRACK_JOBS];

        struct SendMutPtr<T>(*mut T);
        impl<T> SendMutPtr<T> {
            #[inline]
            fn ptr(&self) -> *mut T {
                self.0
            }
        }
        // SAFETY: 各工作线程仅通过严格互异的 `slot_indices[job_idx]` 或 `job_idx` 访问互不重叠的元素，
        // 且整个波次在 `execute_wave` 返回前完成屏障同步。
        unsafe impl<T: Send> Sync for SendMutPtr<T> {}
        // SAFETY: 各工作线程仅通过严格互异的 `slot_indices[job_idx]` 或 `job_idx` 访问互不重叠的元素，
        // 且整个波次在 `execute_wave` 返回前完成屏障同步。
        unsafe impl<T: Send> Send for SendMutPtr<T> {}

        let slots_ptr = SendMutPtr(self.slots.as_mut_ptr());
        let drums_ptr = SendMutPtr(self.drums.as_mut_ptr());
        let armed_ptr = SendMutPtr(self.armed_sources.as_mut_ptr());
        let out_l_ptr = SendMutPtr(out_lefts.as_mut_ptr());
        let out_r_ptr = SendMutPtr(out_rights.as_mut_ptr());
        let dn_ptr = SendMutPtr(note_deltas.as_mut_ptr());
        let dd_ptr = SendMutPtr(drum_deltas.as_mut_ptr());

        let drum_slots: &[Option<(EntityId, DrumsParams)>] = &self.drum_slots;
        let tables: &PolySynthTables = &self.tables;
        let position = self.position;

        pool.execute_wave(count, |job_idx| {
            let slot_idx = slot_indices[job_idx];
            // SAFETY: `job_idx < count <= out_lefts.len().min(out_rights.len())`，每个 `job_idx` 唯一。
            let (out_l, out_r) = unsafe {
                (
                    core::slice::from_raw_parts_mut(
                        out_l_ptr.ptr().add(job_idx).cast::<f32>(),
                        frames,
                    ),
                    core::slice::from_raw_parts_mut(
                        out_r_ptr.ptr().add(job_idx).cast::<f32>(),
                        frames,
                    ),
                )
            };
            out_l.fill(0.0);
            let job = &jobs[job_idx];
            if job.stereo_track || job.clip_stereo {
                out_r.fill(0.0);
            }
            if slot_idx != usize::MAX {
                let drum_map = drum_slots[slot_idx].map(|(_, params)| params.notes());
                let track_cc_probe =
                    |controller: u8| cc.map_or(0, |bank| bank.value_for(job.track, controller));
                let cc_ref: Option<&dyn Fn(u8) -> u8> =
                    if cc.is_some_and(|b| b.is_armed_for(job.track)) {
                        Some(&track_cc_probe)
                    } else {
                        None
                    };
                // SAFETY: 上文已校验 `slot_indices[..count]` 互不相等且 `< assigned_len <= slots.len()`。
                let (slot, drum_machine, armed_count) = unsafe {
                    (
                        &mut *slots_ptr.ptr().add(slot_idx),
                        &mut *drums_ptr.ptr().add(slot_idx),
                        &mut *armed_ptr.ptr().add(slot_idx),
                    )
                };
                let (dn, dd) = render_slot_core(
                    slot,
                    drum_machine,
                    armed_count,
                    drum_map,
                    tables,
                    position,
                    true,
                    job.schedule,
                    job.sfz,
                    out_l,
                    if job.stereo_track {
                        Some(&mut out_r[..frames])
                    } else {
                        None
                    },
                    cc_ref,
                );
                // SAFETY: `job_idx < count <= MAX_PARALLEL_TRACK_JOBS`，每个 `job_idx` 独占写入。
                unsafe {
                    *dn_ptr.ptr().add(job_idx) = dn;
                    *dd_ptr.ptr().add(job_idx) = dd;
                }
            }
            if let Some(clips) = job.clips {
                if !job.stereo_track && job.clip_stereo {
                    out_r[..frames].copy_from_slice(&out_l[..frames]);
                }
                crate::audio_clip::mix_into(clips, job.block_start_frame, out_l, out_r);
            }
        });

        for i in 0..count {
            self.notes_triggered = self.notes_triggered.saturating_add(note_deltas[i]);
            self.drum_hits = self.drum_hits.saturating_add(drum_deltas[i]);
        }
    }
}

/// 单次多核并行波次支持的最大并行轨道任务数（栈上定长，零堆分配）。
pub const MAX_PARALLEL_TRACK_JOBS: usize = 64;

/// 多核并行子图调度中的单条独立轨道渲染任务描述（纯只读引用，零堆分配）。
#[derive(Clone, Copy)]
pub struct ParallelTrackJob<'a> {
    /// 轨道身份。
    pub track: EntityId,
    /// 本轨的音符调度表（若有）。
    pub schedule: Option<&'a NoteSchedule>,
    /// 本轨已摊平的 SFZ 乐器（若有）。
    pub sfz: Option<&'a PreparedSfz>,
    /// 本轨的音频片段调度表（若有）。
    pub clips: Option<&'a crate::audio_clip::AudioClipSchedule>,
    /// 本量子起始绝对帧号（供音频片段定位）。
    pub block_start_frame: u64,
    /// 本轨音源是否走立体声双缓冲渲染。
    pub stereo_track: bool,
    /// 本轨音频片段是否含立体声 PCM。
    pub clip_stereo: bool,
}

/// 单槽渲染内核：仅可变借用单条轨道的槽位/鼓机/计数，供单线程与多核并行波次共用。
#[allow(clippy::too_many_arguments)]
fn render_slot_core(
    slot: &mut TrackSlot,
    drum_machine: &mut DrumMachine<DRUM_SLOTS>,
    armed_count: &mut u8,
    drum_map: Option<DrumNoteMap>,
    tables: &PolySynthTables,
    position: u64,
    warm_sfz_buses: bool,
    schedule: Option<&NoteSchedule>,
    sfz: Option<&PreparedSfz>,
    out: &mut [f32],
    mut out_r: Option<&mut [f32]>,
    cc: Option<&dyn Fn(u8) -> u8>,
) -> (u64, u64) {
    let end = position.saturating_add(out.len() as u64);
    let mut notes_triggered = 0u64;
    let mut drum_hits = 0u64;
    *armed_count = 1u8
        .saturating_add(u8::from(drum_map.is_some()))
        .saturating_add(u8::from(sfz.is_some()));

    if warm_sfz_buses && let Some(plan) = sfz {
        slot.sfz.warm_buses(plan, out.len());
    }

    if let Some(schedule) = schedule {
        let notes = schedule.notes();
        if drum_map.is_none()
            && let Some(plan) = sfz
        {
            let bend_probe = |shape: u16, local: u64| schedule.cents_at(shape, local);
            let pitch_probe: Option<&dyn Fn(u16, u64) -> f32> = if schedule.has_pitch_shapes() {
                Some(&bend_probe as &dyn Fn(u16, u64) -> f32)
            } else {
                None
            };
            let mut offset = 0usize;
            let mut cursor_frame = position;
            loop {
                while let Some(note) = notes.get(slot.cursor) {
                    if note.start_sample >= end {
                        break;
                    }
                    if note.start_sample > cursor_frame {
                        break;
                    }
                    if note.end_sample > cursor_frame
                        && {
                            slot.sfz.set_held_notes(Some(note.held_before()));
                            true
                        }
                        && slot.sfz.trigger_note_with_pitch(
                            plan,
                            note.pitch,
                            note.velocity,
                            note.start_sample,
                            note.end_sample,
                            schedule.track_gain(),
                            cc,
                            note.pitch_shape,
                            schedule.tune_cents() + note.detune_cents(),
                        ) > 0
                    {
                        notes_triggered = notes_triggered.saturating_add(1);
                    }
                    slot.cursor += 1;
                }
                let boundary = match notes.get(slot.cursor) {
                    Some(note) if note.start_sample < end => note.start_sample.max(cursor_frame),
                    _ => end,
                };
                if boundary > cursor_frame {
                    #[allow(clippy::cast_possible_truncation)]
                    let length = (boundary - cursor_frame) as usize;
                    let length = length.min(out.len().saturating_sub(offset));
                    if length == 0 {
                        break;
                    }
                    match out_r.as_mut() {
                        Some(right) => slot.sfz.render_into_stereo_with_probes(
                            plan,
                            cursor_frame,
                            &mut out[offset..offset + length],
                            &mut right[offset..offset + length],
                            cc,
                            pitch_probe,
                        ),
                        None => slot.sfz.render_into_with_probes(
                            plan,
                            cursor_frame,
                            &mut out[offset..offset + length],
                            cc,
                            pitch_probe,
                        ),
                    }
                    offset += length;
                    cursor_frame = boundary;
                }
                if cursor_frame >= end || offset >= out.len() {
                    break;
                }
            }
            mix_live_poly_voices(&mut slot.synth, tables, position, out);
            slot.live_position = slot.live_position.max(end);
            if !slot.sfz.has_active_voices() {
                slot.live_sfz = false;
            }
            return (notes_triggered, drum_hits);
        }
        while let Some(note) = notes.get(slot.cursor) {
            if note.start_sample >= end {
                break;
            }
            if note.end_sample > position {
                match drum_map {
                    Some(map) => {
                        if let Some(voice) = map.voice_for(note.pitch) {
                            let mut hit = DrumHit::new(voice, note.start_sample, note.gain);
                            if matches!(voice, DrumVoice::Cowbell | DrumVoice::Bass808) {
                                let cents = schedule.cents_at(note.pitch_shape(), 0);
                                if cents != 0.0 {
                                    hit = hit.with_pitch_ratio(tune_ratio_from_cents(cents));
                                }
                            }
                            drum_machine.trigger(hit);
                            drum_hits = drum_hits.saturating_add(1);
                            notes_triggered = notes_triggered.saturating_add(1);
                        } else if let Some(plan) = sfz {
                            slot.sfz.set_held_notes(Some(note.held_before()));
                            if slot.sfz.trigger_note_with_pitch(
                                plan,
                                note.pitch,
                                note.velocity,
                                note.start_sample,
                                note.end_sample,
                                schedule.track_gain(),
                                cc,
                                note.pitch_shape,
                                schedule.tune_cents() + note.detune_cents(),
                            ) > 0
                            {
                                notes_triggered = notes_triggered.saturating_add(1);
                            }
                        }
                    }
                    None => match sfz {
                        Some(plan) => {
                            slot.sfz.set_held_notes(Some(note.held_before()));
                            if slot.sfz.trigger_note_with_pitch(
                                plan,
                                note.pitch,
                                note.velocity,
                                note.start_sample,
                                note.end_sample,
                                schedule.track_gain(),
                                cc,
                                note.pitch_shape,
                                schedule.tune_cents() + note.detune_cents(),
                            ) > 0
                            {
                                notes_triggered = notes_triggered.saturating_add(1);
                            }
                        }
                        None if slot.folk.armed() => {
                            let velocity_gain = velocity_gain(note.velocity());
                            let output_gain = if velocity_gain > 0.0 {
                                note.gain() / velocity_gain
                            } else {
                                0.0
                            };
                            slot.folk.note_on_with_pitch(
                                note.start_sample(),
                                note.end_sample(),
                                note.pitch(),
                                note.velocity(),
                                note.freq_hz(),
                                output_gain,
                                note.pitch_shape(),
                            );
                            if note.velocity() > 0 && output_gain > 0.0 {
                                notes_triggered = notes_triggered.saturating_add(1);
                            }
                        }
                        None if slot.modal.armed() => {
                            let velocity_gain = velocity_gain(note.velocity());
                            let output_gain = if velocity_gain > 0.0 {
                                note.gain() / velocity_gain
                            } else {
                                0.0
                            };
                            let _ = slot.modal.note_on_with_pitch(
                                note.start_sample(),
                                note.end_sample(),
                                note.pitch(),
                                note.velocity(),
                                note.freq_hz(),
                                output_gain,
                                note.pitch_shape(),
                            );
                            if note.velocity() > 0 && output_gain > 0.0 {
                                notes_triggered = notes_triggered.saturating_add(1);
                            }
                        }
                        None => {
                            slot.synth.note_on(
                                NoteEvent::new(
                                    note.start_sample,
                                    note.end_sample,
                                    note.freq_hz,
                                    note.gain,
                                )
                                .with_pitch_shape(note.pitch_shape),
                                tables,
                            );
                            notes_triggered = notes_triggered.saturating_add(1);
                        }
                    },
                }
            }
            slot.cursor += 1;
        }
    }

    let mut drum_stereo_written = false;
    match drum_map {
        Some(_) => {
            slot.modal.silence();
            slot.folk.silence();
            if let Some(plan) = sfz {
                let bend_probe = |shape: u16, local: u64| {
                    schedule.map_or(0.0, |schedule| schedule.cents_at(shape, local))
                };
                let pitch_probe: Option<&dyn Fn(u16, u64) -> f32> = match schedule {
                    Some(schedule) if schedule.has_pitch_shapes() => {
                        Some(&bend_probe as &dyn Fn(u16, u64) -> f32)
                    }
                    _ => None,
                };
                match out_r.as_deref_mut() {
                    Some(right) if !has_live_poly_voice(&slot.synth) => {
                        slot.sfz.render_into_stereo_with_probes(
                            plan,
                            position,
                            out,
                            right,
                            cc,
                            pitch_probe,
                        );
                        drum_machine.render_stereo_additive(position, out, right);
                        drum_stereo_written = true;
                    }
                    _ => {
                        out.fill(0.0);
                        slot.sfz
                            .render_into_with_probes(plan, position, out, cc, pitch_probe);
                        drum_machine.render_additive(position, out);
                    }
                }
            } else {
                slot.sfz.silence();
                match out_r.as_deref_mut() {
                    Some(right) if !has_live_poly_voice(&slot.synth) => {
                        drum_machine.render_stereo(position, out, right);
                        drum_stereo_written = true;
                    }
                    _ => drum_machine.render(position, out),
                }
            }
        }
        None => match sfz {
            Some(plan) => {
                slot.modal.silence();
                slot.folk.silence();
                let bend_probe = |shape: u16, local: u64| {
                    schedule.map_or(0.0, |schedule| schedule.cents_at(shape, local))
                };
                let pitch_probe: Option<&dyn Fn(u16, u64) -> f32> = match schedule {
                    Some(schedule) if schedule.has_pitch_shapes() => {
                        Some(&bend_probe as &dyn Fn(u16, u64) -> f32)
                    }
                    _ => None,
                };
                slot.sfz
                    .render_into_with_probes(plan, position, out, cc, pitch_probe);
            }
            None if slot.folk.armed() => {
                slot.sfz.silence();
                slot.modal.silence();
                let bend_probe = |shape: u16, local: u64| {
                    schedule.map_or(0.0, |schedule| schedule.cents_at(shape, local))
                };
                let pitch_probe: Option<&dyn Fn(u16, u64) -> f32> = match schedule {
                    Some(schedule) if schedule.has_pitch_shapes() => {
                        Some(&bend_probe as &dyn Fn(u16, u64) -> f32)
                    }
                    _ => None,
                };
                match out_r.as_deref_mut() {
                    Some(right) => {
                        slot.folk
                            .render_stereo_with_pitch(position, out, right, pitch_probe);
                        drum_stereo_written = true;
                    }
                    None => slot.folk.render_with_pitch(position, out, pitch_probe),
                }
            }
            None if slot.modal.armed() => {
                slot.sfz.silence();
                slot.folk.silence();
                let bend_probe = |shape: u16, local: u64| {
                    schedule.map_or(0.0, |schedule| schedule.cents_at(shape, local))
                };
                let pitch_probe: Option<&dyn Fn(u16, u64) -> f32> = match schedule {
                    Some(schedule) if schedule.has_pitch_shapes() => {
                        Some(&bend_probe as &dyn Fn(u16, u64) -> f32)
                    }
                    _ => None,
                };
                match out_r.as_deref_mut() {
                    Some(right) => {
                        slot.modal
                            .render_stereo_with_pitch(position, out, right, pitch_probe);
                        drum_stereo_written = true;
                    }
                    None => slot.modal.render_with_pitch(position, out, pitch_probe),
                }
            }
            None => {
                slot.sfz.silence();
                match schedule {
                    Some(schedule) if schedule.has_pitch_shapes() => {
                        let probe = |shape: u16, local: u64| schedule.cents_at(shape, local);
                        slot.synth.render_with_pitch(
                            tables,
                            position,
                            out,
                            Some(&probe as &dyn Fn(u16, u64) -> f32),
                        );
                    }
                    _ => slot.synth.render(tables, position, out),
                }
                if slot.tone.synth_stage().is_some() {
                    match out_r.as_deref_mut() {
                        Some(right) => {
                            let n = out.len().min(right.len());
                            for i in 0..n {
                                let (l, r) = slot.synth_stage.process_mono_to_stereo(out[i]);
                                out[i] = l;
                                right[i] = r;
                            }
                            drum_stereo_written = true;
                        }
                        None => {
                            for sample in out.iter_mut() {
                                let (l, r) = slot.synth_stage.process_mono_to_stereo(*sample);
                                *sample = 0.5 * (l + r);
                            }
                        }
                    }
                }
            }
        },
    }
    if drum_map.is_some() || sfz.is_some() {
        mix_live_poly_voices(&mut slot.synth, tables, position, out);
    }
    slot.live_position = slot.live_position.max(end);
    if !slot.sfz.has_active_voices() {
        slot.live_sfz = false;
    }
    if drum_machine.active_slots() == 0 {
        slot.live_drum = false;
    }
    if let Some(right) = out_r
        && !drum_stereo_written
    {
        right.copy_from_slice(out);
    }
    (notes_triggered, drum_hits)
}

/// 检查某轨复音池内是否存在由实时 `EngineEvent::NoteOn` 触发的活跃试听声部（`end_sample == u64::MAX`）。
#[inline]
fn has_live_poly_voice(synth: &PolySynth) -> bool {
    if synth.active_voices() == 0 {
        return false;
    }
    (0..VOICES_PER_TRACK).any(|idx| matches!(synth.debug_voice(idx), Some((true, u64::MAX, _, _))))
}

/// 当轨道主音源为鼓机或 SFZ 时，若用户通过实时 `NoteOn` 触发了复音试听声部，
fn mix_live_poly_voices(
    synth: &mut PolySynth,
    tables: &PolySynthTables,
    position: u64,
    out: &mut [f32],
) {
    if !has_live_poly_voice(synth) {
        return;
    }
    let mut live_chunk = [0.0_f32; 256];
    let mut offset = 0usize;
    while offset < out.len() {
        let take = (out.len() - offset).min(live_chunk.len());
        synth.render(
            tables,
            position.saturating_add(offset as u64),
            &mut live_chunk[..take],
        );
        for (dst, src) in out[offset..offset + take]
            .iter_mut()
            .zip(live_chunk[..take].iter())
        {
            *dst += *src;
        }
        offset += take;
    }
}

/// 触发一个音符、窃取选择与 3 ms 淡出：**已上移到 `yeban-dsp`**。
#[must_use]
fn sanitise_sample_rate(sample_rate: u32) -> f32 {
    let value = sample_rate as f32;
    if value.is_finite() && value >= MIN_SAMPLE_RATE {
        value
    } else {
        MIN_SAMPLE_RATE
    }
}

/// tick → 样本位置（**构造期**，不在实时路径上）。
pub use yeban_model::time_math::tick_to_sample;

/// 每 tick 的样本数（`bpm` 非法时退回 120 BPM；`sample_rate == 0` 时退回 48 kHz）。
#[must_use]
pub fn samples_per_tick(bpm: f64, sample_rate: u32) -> f64 {
    let bpm = if bpm.is_finite() && bpm > 0.0 {
        bpm
    } else {
        120.0
    };
    let sample_rate = if sample_rate == 0 {
        yeban_model::DEFAULT_SAMPLE_RATE_HZ
    } else {
        sample_rate
    };
    yeban_model::time_math::samples_per_tick(bpm, PPQ, sample_rate)
}

/// tick → 帧的**构造期**适配层：空 tempo_map 走恒定 BPM 旧路径（逐位不变），
#[derive(Clone, Copy)]
pub(crate) struct TickTimebase<'a> {
    tempo: &'a yeban_model::time_math::TempoMap,
    constant_per_tick: f64,
    sample_rate: u32,
}

impl<'a> TickTimebase<'a> {
    pub(crate) fn new(tempo: &'a yeban_model::time_math::TempoMap, sample_rate: u32) -> Self {
        Self {
            tempo,
            constant_per_tick: samples_per_tick(tempo.base_bpm(), sample_rate),
            sample_rate,
        }
    }

    /// 绝对 tick → 绝对帧。
    pub(crate) fn sample_at(&self, tick: u64) -> Option<u64> {
        if self.tempo.is_constant() {
            tick_to_sample(tick, self.constant_per_tick)
        } else {
            self.tempo.frames_at_tick(tick, PPQ, self.sample_rate)
        }
    }

    /// 相对 `anchor` 的本地 tick 偏移 → 本地帧偏移（弯音/滑音的局部坐标用）。
    pub(crate) fn local_sample(&self, anchor: u64, local: u64) -> Option<u64> {
        if self.tempo.is_constant() {
            tick_to_sample(local, self.constant_per_tick)
        } else {
            let end =
                self.tempo
                    .frames_at_tick(anchor.saturating_add(local), PPQ, self.sample_rate)?;
            let start = self.tempo.frames_at_tick(anchor, PPQ, self.sample_rate)?;
            end.checked_sub(start)
        }
    }
}

/// 线性增益：`velocity / 127`（IEEE 精确类除法）。
#[must_use]
pub fn velocity_gain(velocity: u8) -> f32 {
    f32::from(velocity.min(127)) / 127.0
}

/// 音轨可闻门：静音，或"有轨道独奏而自己既不独奏也不独奏安全"时为 `false`。
#[must_use]
pub fn track_is_audible(mute: bool, solo: bool, solo_safe: bool, any_solo: bool) -> bool {
    !mute && (!any_solo || solo || solo_safe)
}

/// ⭐ G5（审计 2026-10-27）：[`ToneParams::from_devices`] **真的消费**的
pub const CONSUMED_INSTRUMENT_PARAMS: [&str; 62] = [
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
    "synth_preset",
    "synth_morph_target",
    "synth_morph",
    "timbre_brightness",
    "timbre_warmth",
    "timbre_hardness",
    "timbre_decay",
    "timbre_punch",
    "timbre_motion",
    "folk_preset",
    "folk_morph_target",
    "folk_morph",
    "folk_brightness",
    "folk_warmth",
    "folk_expressiveness",
    "folk_air_rosin",
];

/// [`CONSUMED_INSTRUMENT_PARAMS`] 的成员判定 **∪** 鼓机键位/旋钮名
#[must_use]
pub fn is_consumed_instrument_param(name_lower: &str) -> bool {
    CONSUMED_INSTRUMENT_PARAMS.contains(&name_lower)
        || crate::drums::consumes_drum_param(name_lower)
}

/// 音轨线性增益（dB → 线性；非有限输入按静音处理）。超越函数类，构造期一次。
#[must_use]
pub fn track_gain(volume_db: f32) -> f32 {
    if volume_db.is_finite() {
        db_to_gain(volume_db)
    } else {
        0.0
    }
}
/// ⭐ **单一来源**：一条轨"与力度无关"的增益门 ＝ **可闻门 × 推子**。
#[must_use]
pub fn track_gain_scale(
    mute: bool,
    solo: bool,
    solo_safe: bool,
    any_solo: bool,
    volume_db: f32,
) -> f32 {
    if track_is_audible(mute, solo, solo_safe, any_solo) {
        track_gain(volume_db)
    } else {
        0.0
    }
}

#[cfg(test)]
mod arming_tests {
    use super::*;

    #[test]
    fn zero_resonance_or_filter_env_does_not_arm_filter() {
        let tone = DeviceTone {
            resonance: Some(0.0),
            filter_env_depth: Some(0.0),
            ..DeviceTone::default()
        };
        let params = ToneParams::from_projection(tone);
        assert!(
            params.bypass,
            "仅写 0 的 resonance/filter_env_depth 不应武装低通"
        );
    }

    #[test]
    fn positive_resonance_uses_schema_default_cutoff() {
        let tone = DeviceTone {
            resonance: Some(0.3),
            ..DeviceTone::default()
        };
        let params = ToneParams::from_projection(tone);
        assert!(!params.bypass);
        assert!((params.cutoff_hz - TONE_BYPASS_CUTOFF_HZ).abs() < f32::EPSILON);
    }
}

#[cfg(test)]
mod dynamic_track_slot_tests {
    use super::{
        MAX_TRACK_SLOTS, MIN_TRACK_SLOTS, TRACK_SLOT_HEADROOM, track_slots_for_track_count,
    };

    #[test]
    fn dynamic_track_slots_track_project_size_with_headroom_and_hard_cap() {
        assert_eq!(
            track_slots_for_track_count(0),
            TRACK_SLOT_HEADROOM.max(MIN_TRACK_SLOTS)
        );
        assert_eq!(track_slots_for_track_count(2), 2 + TRACK_SLOT_HEADROOM);
        assert_eq!(track_slots_for_track_count(512), 512 + TRACK_SLOT_HEADROOM);
        assert_eq!(track_slots_for_track_count(2016), MAX_TRACK_SLOTS);
        assert_eq!(track_slots_for_track_count(2048), MAX_TRACK_SLOTS);
        assert_eq!(track_slots_for_track_count(usize::MAX), MAX_TRACK_SLOTS);
    }
}

#[cfg(test)]
mod timbre_law_engine_tests {
    use super::*;
    use yeban_model::builtin_instrument::{
        FOLK_PRESET_NAMES, MODAL_PRESET_NAMES, SYNTH_PRESET_NAMES, builtin_folk_law_device,
        builtin_modal_law_device, builtin_synth_genome_device,
    };

    fn render_single_note_stereo(device: DeviceDefinition) -> (Vec<f32>, Vec<f32>) {
        let track_id = EntityId::new();
        let tone = ToneParams::from_devices(&[device]);
        let mut engine = SynthEngine::with_track_slots(48_000, 8);
        engine.begin_snapshot(
            48_000,
            std::iter::once(&track_id),
            std::iter::once((&track_id, &tone)),
            std::iter::empty(),
        );
        let freq_hz = 261.625_55_f32;
        let note = ScheduledNote {
            start_sample: 0,
            end_sample: 12_000,
            pitch: 60,
            velocity: 108,
            freq_hz,
            phase_inc: phase_increment(freq_hz, 48_000.0),
            gain: 0.85,
            pitch_shape: NO_PITCH_SHAPE,
            held_before: 0,
            detune_cents: 0.0,
        };
        let sched = NoteSchedule {
            notes: Some(std::sync::Arc::from(vec![note])),
            pitch_shapes: None,
            track_gain: 1.0,
            tune_cents: 0.0,
        };
        let total = 9_600_usize;
        let mut out_l = vec![0.0_f32; total];
        let mut out_r = vec![0.0_f32; total];
        let block = 512_usize;
        let mut off = 0_usize;
        while off < total {
            let take = (total - off).min(block);
            engine.render_track_stereo_with_cc(
                track_id,
                Some(&sched),
                None,
                &mut out_l[off..off + take],
                &mut out_r[off..off + take],
                None,
            );
            engine.advance(take);
            off += take;
        }
        (out_l, out_r)
    }

    #[test]
    fn all_folk_law_presets_render_true_stereo_and_respond_to_macros_morph_and_legato() {
        for (idx, name) in FOLK_PRESET_NAMES.iter().enumerate() {
            let dev = builtin_folk_law_device(EntityId::new(), idx);
            let (l, r) = render_single_note_stereo(dev);
            let energy: f64 = l
                .iter()
                .zip(r.iter())
                .map(|(&a, &b)| {
                    assert!(
                        a.is_finite() && b.is_finite(),
                        "non-finite folk sample for {name}"
                    );
                    f64::from(a * a + b * b)
                })
                .sum();
            let stereo_diff: f64 = l
                .iter()
                .zip(r.iter())
                .map(|(&a, &b)| f64::from((a - b) * (a - b)))
                .sum();
            assert!(energy > 1e-2, "folk preset {name} silent");
            assert!(
                stereo_diff > 1e-5,
                "folk preset {name} should render true stereo"
            );
        }

        // Verify Xiao -> Dizi morph + 4-macro adaptation change rendered output measurably.
        let base_dev = builtin_folk_law_device(EntityId::new(), 3);
        let (base_l, _) = render_single_note_stereo(base_dev);

        let mut morph_dev = builtin_folk_law_device(EntityId::new(), 3);
        for param in &mut morph_dev.params {
            match param.name.as_str() {
                "folk_morph_target" => param.value = 2.0,
                "folk_morph" => param.value = 0.70,
                "folk_brightness" => param.value = 0.50,
                "folk_air_rosin" => param.value = 0.35,
                _ => {}
            }
        }
        let (morph_l, _) = render_single_note_stereo(morph_dev);
        let diff: f64 = base_l
            .iter()
            .zip(morph_l.iter())
            .map(|(&a, &b)| f64::from((a - b) * (a - b)))
            .sum();
        assert!(
            diff > 1e-2,
            "folk morph + macros should audibly change rendered waveform"
        );

        // Verify live legato transition on Erhu stays finite and continuous.
        let track_id = EntityId::new();
        let dev = builtin_folk_law_device(EntityId::new(), 0);
        let tone = ToneParams::from_devices(&[dev]);
        assert!(tone.is_folk());
        let mut slot = TrackSlot::empty(48_000);
        slot.id = track_id;
        slot.assigned = true;
        slot.present = true;
        slot.gain_scale = 1.0;
        slot.tone = tone;
        slot.folk.set_params(tone.folk());
        slot.folk.note_on(u64::MAX, 69, 108, 440.0, 1.0);
        let mut l1 = [0.0f32; 2048];
        let mut r1 = [0.0f32; 2048];
        slot.folk.render_stereo(0, &mut l1, &mut r1);
        assert!(slot.folk.has_active());
        slot.folk.note_on(u64::MAX, 71, 104, 493.88, 1.0);
        let mut l2 = [0.0f32; 2048];
        let mut r2 = [0.0f32; 2048];
        slot.folk.render_stereo(2048, &mut l2, &mut r2);
        let leg_energy: f64 = l2.iter().map(|&x| f64::from(x * x)).sum();
        assert!(leg_energy > 1e-2 && l2.iter().all(|x| x.is_finite()));
        assert!(slot.folk.note_off_live(71));
    }

    #[test]
    fn folk_keyswitch_and_midi_cc_control_all_string_engines() {
        // 覆盖二胡(0)、马头琴(1)、古琴(5)、琵琶(6)、中阮(8)、三弦(9)、古筝(16)
        for idx in [0usize, 1, 5, 6, 8, 9, 16] {
            let dev = builtin_folk_law_device(EntityId::new(), idx);
            let tone = ToneParams::from_devices(&[dev]);
            let mut ch = FolkVoiceChannel::new(48_000.0);
            ch.set_params(tone.folk());

            // MIDI CC1(揉弦)、CC5(滑音时长)、CC11(表达力度)、CC68(连奏踏板)
            ch.set_cc(1, 96);
            ch.set_cc(5, 84);
            ch.set_cc(11, 108);
            ch.set_cc(68, 127);

            // Keyswitch C#0 (13) 预置垫指上滑音/绰音，不直接发声
            ch.note_on(u64::MAX, 13, 90, 17.32, 1.0);
            assert!(
                !ch.has_active(),
                "keyswitch should not trigger audio directly (idx={idx})"
            );

            // 主旋律音符 A4 (69)
            ch.note_on(u64::MAX, 69, 100, 440.0, 1.0);
            assert!(
                ch.has_active(),
                "melody note should activate voice (idx={idx})"
            );

            let mut l = [0.0f32; 4096];
            let mut r = [0.0f32; 4096];
            ch.render_stereo(0, &mut l, &mut r);

            // Keyswitch E0 (16) 实时打音，不应覆盖当前持音 pitch=69
            ch.note_on(u64::MAX, 16, 104, 20.60, 1.0);
            assert!(
                ch.holds(69),
                "keyswitch E0 must preserve held melody pitch (idx={idx})"
            );
            ch.render_stereo(4096, &mut l, &mut r);

            // Keyswitch F0 (17) 实时句尾回滑音
            ch.note_on(u64::MAX, 17, 92, 21.83, 1.0);
            assert!(
                ch.holds(69),
                "keyswitch F0 must preserve held melody pitch (idx={idx})"
            );
            ch.render_stereo(8192, &mut l, &mut r);

            let energy: f32 = l.iter().zip(r.iter()).map(|(a, b)| a * a + b * b).sum();
            assert!(
                energy.is_finite() && energy > 1e-4,
                "string instrument idx={idx} must render finite energy after CC & keyswitches"
            );
            assert!(ch.note_off_live(69));
        }
    }

    #[test]
    fn all_coupled_folk_instruments_respond_to_full_cc_and_keyswitches() {
        // 全部 18 件耦合民族乐器：9 件现代民乐 + 9 件唐代古乐（17..=25）
        let cases: &[(usize, u8, f32)] = &[
            (0, 69, 440.0),   // 二胡 A4
            (2, 74, 587.33),  // 竹笛 D5
            (3, 67, 392.00),  // 洞箫 G4
            (4, 62, 293.66),  // 陶埙 D4
            (5, 55, 196.00),  // 古琴 G3
            (6, 67, 392.00),  // 琵琶 G4
            (7, 69, 440.00),  // 唢呐 A4
            (9, 62, 293.66),  // 三弦 D4
            (16, 69, 440.00), // 古筝 A4
            (17, 62, 293.66), // 唐四弦曲项琵琶 D4
            (18, 69, 440.00), // 唐五弦直项琵琶 A4
            (19, 74, 587.33), // 唐代横笛 D5
            (20, 60, 261.63), // 唐代拍板 C4
            (21, 67, 392.00), // 唐代歌板 G4
            (22, 50, 146.83), // 唐代古瑟 D3
            (23, 62, 293.66), // 唐代竖箜篌 D4
            (24, 67, 392.00), // 唐代觱篥 G4
            (25, 69, 440.00), // 唐代双管羌笛 A4
        ];
        for &(idx, midi, hz) in cases {
            let dev = builtin_folk_law_device(EntityId::new(), idx);
            let tone = ToneParams::from_devices(&[dev]);
            let mut ch = FolkVoiceChannel::new(48_000.0);
            ch.set_params(tone.folk());

            // 全套 MIDI CC：CC1 揉弦、CC2 气控、CC5 滑音、CC11 表达、CC64 延音、CC68 连奏、CC74 明亮度
            ch.set_cc(1, 108);
            ch.set_cc(2, 118);
            ch.set_cc(5, 80);
            ch.set_cc(11, 115);
            ch.set_cc(64, 127);
            ch.set_cc(68, 127);
            ch.set_cc(74, 96);

            // Keyswitch C#0 (13) 预置上滑音
            ch.note_on(u64::MAX, 13, 90, 17.32, 1.0);
            assert!(
                !ch.has_active(),
                "keyswitch should not trigger audio (idx={idx})"
            );

            ch.note_on(u64::MAX, midi, 104, hz, 1.0);
            assert!(
                ch.has_active(),
                "melody note should activate coupled voice (idx={idx})"
            );

            let mut l = [0.0f32; 4096];
            let mut r = [0.0f32; 4096];
            let mut energy = 0.0_f32;
            ch.render_stereo(0, &mut l, &mut r);
            energy += l
                .iter()
                .zip(r.iter())
                .map(|(a, b)| a * a + b * b)
                .sum::<f32>();

            // CC20 Zone 2（花舌/轮指/泛音/打音/花板）
            ch.set_cc(20, 72);
            ch.render_stereo(4096, &mut l, &mut r);
            energy += l
                .iter()
                .zip(r.iter())
                .map(|(a, b)| a * a + b * b)
                .sum::<f32>();

            // CC20 Zone 3（句尾回滑音/哭腔）
            ch.set_cc(20, 112);
            ch.render_stereo(8192, &mut l, &mut r);
            energy += l
                .iter()
                .zip(r.iter())
                .map(|(a, b)| a * a + b * b)
                .sum::<f32>();

            assert!(
                energy.is_finite() && energy > 1e-3,
                "coupled folk idx={idx} must render finite energy under full CC: energy={energy}"
            );

            // 抬起延音踏板并释音
            ch.set_cc(64, 0);
            assert!(ch.note_off_live(midi));
        }
    }

    #[test]
    fn all_modal_law_presets_render_true_stereo_and_respond_to_macros_and_morph() {
        for (idx, name) in MODAL_PRESET_NAMES.iter().enumerate() {
            let dev = builtin_modal_law_device(EntityId::new(), idx);
            let (l, r) = render_single_note_stereo(dev);
            let energy: f64 = l
                .iter()
                .zip(r.iter())
                .map(|(&a, &b)| {
                    assert!(
                        a.is_finite() && b.is_finite(),
                        "non-finite modal sample for {name}"
                    );
                    f64::from(a * a + b * b)
                })
                .sum();
            let stereo_diff: f64 = l
                .iter()
                .zip(r.iter())
                .map(|(&a, &b)| f64::from((a - b) * (a - b)))
                .sum();
            assert!(energy > 1e-2, "modal preset {name} silent");
            assert!(
                stereo_diff > 1e-4,
                "modal preset {name} should render true stereo"
            );
        }

        // Verify 4-macro adaptation & morph change output measurably.
        let base_dev = builtin_modal_law_device(EntityId::new(), 0);
        let (base_l, _) = render_single_note_stereo(base_dev);

        let mut morph_dev = builtin_modal_law_device(EntityId::new(), 0);
        for param in &mut morph_dev.params {
            match param.name.as_str() {
                "modal_morph_target" => param.value = 2.0,
                "modal_morph" => param.value = 0.65,
                "timbre_brightness" => param.value = 0.6,
                _ => {}
            }
        }
        let (morph_l, _) = render_single_note_stereo(morph_dev);
        let diff: f64 = base_l
            .iter()
            .zip(morph_l.iter())
            .map(|(&a, &b)| f64::from((a - b) * (a - b)))
            .sum();
        assert!(
            diff > 1e-2,
            "modal morph + macro should audibly change rendered waveform"
        );
    }

    #[test]
    fn all_synth_genome_presets_render_true_stereo_and_respond_to_macros_and_morph() {
        for (idx, name) in SYNTH_PRESET_NAMES.iter().enumerate() {
            let dev = builtin_synth_genome_device(EntityId::new(), idx);
            let (l, r) = render_single_note_stereo(dev);
            let energy: f64 = l
                .iter()
                .zip(r.iter())
                .map(|(&a, &b)| {
                    assert!(
                        a.is_finite() && b.is_finite(),
                        "non-finite synth sample for {name}"
                    );
                    f64::from(a * a + b * b)
                })
                .sum();
            let stereo_diff: f64 = l
                .iter()
                .zip(r.iter())
                .map(|(&a, &b)| f64::from((a - b) * (a - b)))
                .sum();
            assert!(energy > 1e-2, "synth preset {name} silent");
            assert!(
                stereo_diff > 1e-4,
                "synth preset {name} should render true stereo"
            );
        }

        let base_dev = builtin_synth_genome_device(EntityId::new(), 0);
        let (base_l, _) = render_single_note_stereo(base_dev);

        let mut morph_dev = builtin_synth_genome_device(EntityId::new(), 0);
        for param in &mut morph_dev.params {
            match param.name.as_str() {
                "synth_morph_target" => param.value = 7.0,
                "synth_morph" => param.value = 0.6,
                "timbre_brightness" => param.value = 0.5,
                "timbre_motion" => param.value = 0.6,
                _ => {}
            }
        }
        let (morph_l, _) = render_single_note_stereo(morph_dev);
        let diff: f64 = base_l
            .iter()
            .zip(morph_l.iter())
            .map(|(&a, &b)| f64::from((a - b) * (a - b)))
            .sum();
        assert!(
            diff > 1e-2,
            "synth morph + macro should audibly change rendered waveform"
        );
    }

    #[test]
    fn modal_law_voice_honors_microtonal_freq_hz_not_integer_pitch() {
        let dev = builtin_modal_law_device(EntityId::new(), 0);
        let tone = ToneParams::from_devices(&[dev]);
        let modal_tone = tone.modal().expect("modal law tone");

        let mut pool_a = ModalVoicePool::new(48_000.0);
        pool_a.set_params(Some(modal_tone));
        pool_a.note_on(24_000, 60, 100, 261.6256, 1.0);
        let mut out_a = vec![0.0_f32; 4096];
        pool_a.render(0, &mut out_a);

        // 相同整数 pitch=60，但传入 +50 cents 微分音 freq_hz
        let mut pool_b = ModalVoicePool::new(48_000.0);
        pool_b.set_params(Some(modal_tone));
        pool_b.note_on(24_000, 60, 100, 261.6256 * 2.0_f32.powf(50.0 / 1200.0), 1.0);
        let mut out_b = vec![0.0_f32; 4096];
        pool_b.render(0, &mut out_b);

        let diff_sq: f64 = out_a
            .iter()
            .zip(&out_b)
            .map(|(&a, &b)| f64::from((a - b) * (a - b)))
            .sum();
        assert!(
            diff_sq > 1e-2,
            "ModalVoicePool must honor freq_hz (tune_cents) for ModalInstrumentVoice: diff_sq={diff_sq}"
        );
    }

    #[test]
    fn live_pitch_wheel_and_mpe_bend_affect_folk_and_modal_live_voices() {
        let folk_dev = builtin_folk_law_device(EntityId::new(), 0);
        let modal_dev = builtin_modal_law_device(EntityId::new(), 4);

        for (label, dev) in [("folk", folk_dev), ("modal", modal_dev)] {
            let track = EntityId::new();
            let tone = ToneParams::from_devices(&[dev]);

            let render_live = |use_wheel: bool, use_mpe: bool| -> Vec<f32> {
                let mut engine = SynthEngine::with_track_slots(48_000, 2);
                engine.begin_snapshot(
                    48_000,
                    std::iter::once(&track),
                    std::iter::once((&track, &tone)),
                    std::iter::empty(),
                );
                engine.slots[0].gain_scale = 1.0;
                let _ = engine.note_on(track, 69, 100);
                if use_wheel {
                    engine.set_live_pitch_bend(track, 127);
                }
                if use_mpe {
                    assert!(engine.set_mpe_expression(track, 0, 4.0, 0.8, 0.5));
                }
                let mut buf = vec![0.0_f32; 4096];
                for chunk in buf.chunks_mut(128) {
                    engine.render_live_voices(track, chunk);
                }
                buf
            };

            let flat = render_live(false, false);
            let wheel = render_live(true, false);
            let mpe = render_live(false, true);

            let wheel_diff: f64 = flat
                .iter()
                .zip(&wheel)
                .map(|(&a, &b)| f64::from((a - b) * (a - b)))
                .sum();
            let mpe_diff: f64 = flat
                .iter()
                .zip(&mpe)
                .map(|(&a, &b)| f64::from((a - b) * (a - b)))
                .sum();
            assert!(
                wheel_diff > 1e-3,
                "{label} live pitch wheel must shift live voice audio: diff={wheel_diff}"
            );
            assert!(
                mpe_diff > 1e-3,
                "{label} MPE pitch bend must shift live voice audio: diff={mpe_diff}"
            );
        }
    }
}
