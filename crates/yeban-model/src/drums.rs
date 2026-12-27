//! **鼓机识别表**：鼓机键位名、音色旋钮名与它们的投影规则 ——

use yeban_dsp::drums::{ClapParams, DrumKitParams, KickStyle};

use crate::project::{DeviceDefinition, DeviceKind};

/// 五个键位名的**规范拼写**（下标 = 键位槽位，顺序 = `DrumVoice::ALL`）。
pub const DRUM_NOTE_NAMES: [&str; NOTE_SLOTS] = [
    "kick_note",
    "snare_note",
    "closed_hat_note",
    "open_hat_note",
    "clap_note",
];

/// 诊断：这台设备是**鼓机形状但键位不全**时，逐条点名缺的键位名；其余情况 `None`。
#[must_use]
pub fn incomplete_drum_note_map(device: &DeviceDefinition) -> Option<Vec<&'static str>> {
    if device.kind != DeviceKind::InternalInstrument {
        return None;
    }
    let mut seen_any = false;
    let mut notes: [Option<u8>; NOTE_SLOTS] = [None; NOTE_SLOTS];
    for param in &device.params {
        let name = param.name.to_ascii_lowercase();
        if let Some(index) = note_slot(&name) {
            seen_any = true;
            notes[index] = note_from_f32(param.value);
        }
    }
    if !seen_any {
        return None;
    }
    let missing: Vec<&'static str> = DRUM_NOTE_NAMES
        .iter()
        .enumerate()
        .filter(|(index, _)| notes[*index].is_none())
        .map(|(_, name)| *name)
        .collect();
    if missing.is_empty() {
        None
    } else {
        Some(missing)
    }
}

/// 五个键位在投影中间态里的下标（顺序 = `DrumVoice::ALL`）。
pub const NOTE_SLOTS: usize = 5;

/// 参数名 → 键位下标（`None` = 不是键位名）。
#[must_use]
pub fn note_slot(name: &str) -> Option<usize> {
    match name {
        "kick_note" => Some(0),
        "snare_note" => Some(1),
        "closed_hat_note" => Some(2),
        "open_hat_note" => Some(3),
        "clap_note" => Some(4),
        _ => None,
    }
}

/// 可选键位槽位数（2026-11-18 八件；逐件＋侧链期 4 加 808 低音为 9）。
pub const EXTRA_NOTE_SLOTS: usize = 9;

/// 可选九件的**规范拼写**（下标 = 可选键位槽位）。
pub const DRUM_EXTRA_NOTE_NAMES: [&str; EXTRA_NOTE_SLOTS] = [
    "rim_note",
    "tom_low_note",
    "tom_mid_note",
    "tom_high_note",
    "crash_note",
    "ride_note",
    "cowbell_note",
    "shaker_note",
    "bass808_note",
];

/// 参数名 → **可选**键位下标（`None` = 不是可选键位名）。
#[must_use]
pub fn extra_note_slot(name: &str) -> Option<usize> {
    match name {
        "rim_note" => Some(0),
        "tom_low_note" => Some(1),
        "tom_mid_note" => Some(2),
        "tom_high_note" => Some(3),
        "crash_note" => Some(4),
        "ride_note" => Some(5),
        "cowbell_note" => Some(6),
        "shaker_note" => Some(7),
        "bass808_note" => Some(8),
        _ => None,
    }
}

/// 默认鼓机设备的显示名（与 `yeban-theory` 的 `kit_setup` 电子族设备名同字 ——
pub const DEFAULT_DRUM_DEVICE_NAME: &str = "Yeban Drum Kit (Synth)";

/// 默认鼓机设备的**通用 MIDI 打击乐键位**：核心五件 + 可选九件。
pub const DRUM_GM_KEYS: [(&str, f32); 14] = [
    ("kick_note", 36.0),
    ("snare_note", 38.0),
    ("closed_hat_note", 42.0),
    ("open_hat_note", 46.0),
    ("clap_note", 39.0),
    ("rim_note", 37.0),
    ("tom_low_note", 43.0),
    ("tom_mid_note", 45.0),
    ("tom_high_note", 48.0),
    ("crash_note", 49.0),
    ("ride_note", 51.0),
    ("cowbell_note", 56.0),
    ("shaker_note", 82.0),
    ("bass808_note", 35.0),
];

/// 一台**可以直接发声**的默认鼓机（合成鼓机，电子件）：十四键位全写。
#[must_use]
pub fn default_drum_device(id: crate::EntityId) -> DeviceDefinition {
    DeviceDefinition {
        id,
        name: DEFAULT_DRUM_DEVICE_NAME.to_owned(),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: DRUM_GM_KEYS
            .iter()
            .map(|(name, value)| crate::ParameterValue {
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

/// 键位取值：非有限 ⇒ `None`（规则 5：整台设备不识别）；否则四舍五入并钳到 `0..=127`。
#[must_use]
pub fn note_from_f32(value: f32) -> Option<u8> {
    if !value.is_finite() {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let note = value.round().clamp(0.0, 127.0) as u8;
    Some(note)
}

/// 开关量 `f32 → bool`：非有限 ⇒ `false`；`>= 0.5` ⇒ `true`。
#[must_use]
fn bool_from_f32(value: f32) -> bool {
    value.is_finite() && value >= 0.5
}

/// `clap_bursts` 的 `f32 → u32`：非有限 ⇒ 器件默认值（规则 5）。
#[must_use]
fn bursts_from_f32(value: f32) -> u32 {
    if !value.is_finite() {
        return ClapParams::DEFAULT.bursts;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bursts = value.round().clamp(0.0, f32::from(u16::MAX)) as u32;
    bursts
}

/// 这台设备里**引擎不认**的鼓机参数名（保持设备 `params` 的原拼写、按出现顺序）。
#[must_use]
pub fn unknown_kit_param_names(device: &DeviceDefinition) -> Vec<String> {
    let mut kit = DrumKitParams::DEFAULT;
    let mut unknown = Vec::new();
    for param in &device.params {
        let name = param.name.to_ascii_lowercase();
        if note_slot(&name).is_some() || extra_note_slot(&name).is_some() {
            continue;
        }
        if apply_kit_knob(&mut kit, &name, param.value) {
            continue;
        }
        unknown.push(param.name.clone());
    }
    unknown
}

/// 把一条**音色旋钮**写进投影；返回它是否被认下（名字已转小写）。
pub fn apply_kit_knob(kit: &mut DrumKitParams, name: &str, value: f32) -> bool {
    match name {
        "kick_tune_hz" => kit.kick.tune_hz = value,
        "kick_glide_hz" => kit.kick.glide_hz = value,
        "kick_glide_s" => kit.kick.glide_s = value,
        "kick_attack_s" => kit.kick.attack_s = value,
        "kick_decay_s" => kit.kick.decay_s = value,
        "kick_level" => kit.kick.level = value,
        "kick_pan" => kit.kick.pan = value,
        "kick_style" => kit.kick_style = KickStyle::from_f32(value),
        "anatomy_softness" => kit.anatomy.softness = value,
        "anatomy_click_amount" => kit.anatomy.click_amount = value,
        "anatomy_tame_highs" => kit.anatomy.tame_highs = value,
        "anatomy_grit" => kit.anatomy.grit = value,
        "anatomy_boom_to_where" => kit.anatomy.boom_to_where = value,
        "anatomy_hit_skin" => kit.anatomy.hit_skin = value,
        "anatomy_rumble" => kit.anatomy.rumble = value,
        "anatomy_base_pitch_hz" => kit.anatomy.base_pitch_hz = value,
        "anatomy_volume" => kit.anatomy.volume = value,
        "anatomy_sub_mute" => kit.anatomy.sub_mute = bool_from_f32(value),
        "anatomy_sub_solo" => kit.anatomy.sub_solo = bool_from_f32(value),
        "anatomy_thump_mute" => kit.anatomy.thump_mute = bool_from_f32(value),
        "anatomy_thump_solo" => kit.anatomy.thump_solo = bool_from_f32(value),
        "anatomy_click_mute" => kit.anatomy.click_mute = bool_from_f32(value),
        "anatomy_click_solo" => kit.anatomy.click_solo = bool_from_f32(value),
        "snare_tone_hz" => kit.snare.tone_hz = value,
        "snare_tone_ratio" => kit.snare.tone_ratio = value,
        "snare_tone_decay_s" => kit.snare.tone_decay_s = value,
        "snare_tone_level" => kit.snare.tone_level = value,
        "snare_noise_highpass_hz" => kit.snare.noise_highpass_hz = value,
        "snare_noise_lowpass_hz" => kit.snare.noise_lowpass_hz = value,
        "snare_noise_decay_s" => kit.snare.noise_decay_s = value,
        "snare_noise_level" => kit.snare.noise_level = value,
        "snare_attack_s" => kit.snare.attack_s = value,
        "snare_level" => kit.snare.level = value,
        "snare_pan" => kit.snare.pan = value,
        "hihat_base_hz" => kit.hihat.base_hz = value,
        "hihat_highpass_hz" => kit.hihat.highpass_hz = value,
        "hihat_lowpass_hz" => kit.hihat.lowpass_hz = value,
        "hihat_attack_s" => kit.hihat.attack_s = value,
        "hihat_closed_decay_s" => kit.hihat.closed_decay_s = value,
        "hihat_open_decay_s" => kit.hihat.open_decay_s = value,
        "hihat_level" => kit.hihat.level = value,
        "hihat_pan" => kit.hihat.pan = value,
        "clap_highpass_hz" => kit.clap.highpass_hz = value,
        "clap_lowpass_hz" => kit.clap.lowpass_hz = value,
        "clap_bursts" => kit.clap.bursts = bursts_from_f32(value),
        "clap_burst_decay_s" => kit.clap.burst_decay_s = value,
        "clap_burst_spacing_s" => kit.clap.burst_spacing_s = value,
        "clap_attack_s" => kit.clap.attack_s = value,
        "clap_decay_s" => kit.clap.decay_s = value,
        "clap_level" => kit.clap.level = value,
        "clap_pan" => kit.clap.pan = value,
        "tom_tune_hz" => kit.tom.tune_hz = value,
        "tom_glide_hz" => kit.tom.glide_hz = value,
        "tom_glide_s" => kit.tom.glide_s = value,
        "tom_attack_s" => kit.tom.attack_s = value,
        "tom_decay_s" => kit.tom.decay_s = value,
        "tom_level" => kit.tom.level = value,
        "tom_pan" => kit.tom.pan = value,
        "rim_tone_hz" => kit.rim.tone_hz = value,
        "rim_noise_highpass_hz" => kit.rim.noise_highpass_hz = value,
        "rim_noise_lowpass_hz" => kit.rim.noise_lowpass_hz = value,
        "rim_decay_s" => kit.rim.decay_s = value,
        "rim_attack_s" => kit.rim.attack_s = value,
        "rim_level" => kit.rim.level = value,
        "rim_pan" => kit.rim.pan = value,
        "shaker_highpass_hz" => kit.shaker.highpass_hz = value,
        "shaker_lowpass_hz" => kit.shaker.lowpass_hz = value,
        "shaker_attack_s" => kit.shaker.attack_s = value,
        "shaker_decay_s" => kit.shaker.decay_s = value,
        "shaker_level" => kit.shaker.level = value,
        "shaker_pan" => kit.shaker.pan = value,
        "cowbell_freq_a_hz" => kit.cowbell.freq_a_hz = value,
        "cowbell_freq_b_hz" => kit.cowbell.freq_b_hz = value,
        "cowbell_highpass_hz" => kit.cowbell.highpass_hz = value,
        "cowbell_lowpass_hz" => kit.cowbell.lowpass_hz = value,
        "cowbell_attack_s" => kit.cowbell.attack_s = value,
        "cowbell_decay_s" => kit.cowbell.decay_s = value,
        "cowbell_level" => kit.cowbell.level = value,
        "cowbell_pan" => kit.cowbell.pan = value,
        "crash_base_hz" => kit.crash.base_hz = value,
        "crash_highpass_hz" => kit.crash.highpass_hz = value,
        "crash_lowpass_hz" => kit.crash.lowpass_hz = value,
        "crash_attack_s" => kit.crash.attack_s = value,
        "crash_decay_s" => kit.crash.decay_s = value,
        "crash_level" => kit.crash.level = value,
        "crash_pan" => kit.crash.pan = value,
        "ride_base_hz" => kit.ride.base_hz = value,
        "ride_highpass_hz" => kit.ride.highpass_hz = value,
        "ride_lowpass_hz" => kit.ride.lowpass_hz = value,
        "ride_attack_s" => kit.ride.attack_s = value,
        "ride_decay_s" => kit.ride.decay_s = value,
        "ride_level" => kit.ride.level = value,
        "ride_pan" => kit.ride.pan = value,
        "bass808_tune_hz" => kit.bass808.tune_hz = value,
        "bass808_glide_hz" => kit.bass808.glide_hz = value,
        "bass808_glide_s" => kit.bass808.glide_s = value,
        "bass808_attack_s" => kit.bass808.attack_s = value,
        "bass808_decay_s" => kit.bass808.decay_s = value,
        "bass808_level" => kit.bass808.level = value,
        "bass808_drive" => kit.bass808.drive = value,
        "bass808_pan" => kit.bass808.pan = value,
        "bass808_fm" => kit.bass808.fm = value,
        "bass808_portamento_s" => kit.bass808.portamento_s = value,
        "tom_talking" => kit.tom.talking = value,
        "cowbell_phonk" => kit.cowbell.phonk = value,
        "rim_squeak" => kit.rim.squeak = value,
        "snare_bleed" => kit.snare.bleed = value,
        "choke_group_kick" => kit.choke_groups[0] = value.clamp(0.0, 15.0) as u8,
        "choke_group_snare" => kit.choke_groups[1] = value.clamp(0.0, 15.0) as u8,
        "choke_group_closed_hat" => kit.choke_groups[2] = value.clamp(0.0, 15.0) as u8,
        "choke_group_open_hat" => kit.choke_groups[3] = value.clamp(0.0, 15.0) as u8,
        "choke_group_clap" => kit.choke_groups[4] = value.clamp(0.0, 15.0) as u8,
        "choke_group_tom_low" => kit.choke_groups[5] = value.clamp(0.0, 15.0) as u8,
        "choke_group_tom_mid" => kit.choke_groups[6] = value.clamp(0.0, 15.0) as u8,
        "choke_group_tom_high" => kit.choke_groups[7] = value.clamp(0.0, 15.0) as u8,
        "choke_group_rimshot" => kit.choke_groups[8] = value.clamp(0.0, 15.0) as u8,
        "choke_group_shaker" => kit.choke_groups[9] = value.clamp(0.0, 15.0) as u8,
        "choke_group_cowbell" => kit.choke_groups[10] = value.clamp(0.0, 15.0) as u8,
        "choke_group_crash" => kit.choke_groups[11] = value.clamp(0.0, 15.0) as u8,
        "choke_group_ride" => kit.choke_groups[12] = value.clamp(0.0, 15.0) as u8,
        "choke_group_bass808" => kit.choke_groups[13] = value.clamp(0.0, 15.0) as u8,
        "master_level" => kit.master_level = value,
        "master_ceiling_db" | "drum_master_ceiling_db" | "kit_output_ceiling_db" => {
            kit.master_ceiling_db = value;
        }
        _ => return false,
    }
    true
}

/// ⭐ G5（审计 2026-10-27）：给定参数名（小写）是否在鼓机识别表里？
#[must_use]
pub fn consumes_drum_param(name_lower: &str) -> bool {
    if note_slot(name_lower).is_some() || extra_note_slot(name_lower).is_some() {
        return true;
    }
    let mut probe = DrumKitParams::DEFAULT;
    apply_kit_knob(&mut probe, name_lower, 0.0)
}
