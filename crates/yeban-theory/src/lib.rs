//! # yeban-theory — 乐理与流派规则引擎
#![forbid(unsafe_code)]

pub mod chord;
pub mod drum;
pub mod drum_gen;
pub mod drum_preset;
pub mod error;
pub mod genre;
pub mod melody;
pub mod pitch;
pub mod progression;
pub mod rhythm;
pub mod scale;
pub mod swing;
pub mod voice_leading;

pub use chord::{Chord, ChordKind, Tonality};
pub use drum::{
    Backbeat, DRUM_VOICE_COUNT, DrumHit, DrumPattern, DrumStyle, DrumVoice, default_backbeat,
    drum_pattern, is_meter_group_start, styled_drum_pattern, swung_drum_pattern,
    swung_styled_drum_pattern,
};
pub use drum_gen::{
    DrumGenError, DrumGenParams, GeneratedDrumNote, KNOB_MAX, STEP_TICKS, TICKS_PER_BAR,
    generate_drum_pattern, generate_drum_pattern_for_role,
};
pub use drum_preset::{
    ACOUSTIC_KIT_KEYS, ACOUSTIC_KIT_SFZ_PATH, DRUM_STYLE_FORMAT, DRUM_STYLE_FORMAT_VERSION,
    DrumAutomationCurve, DrumAutomationLanding, DrumAutomationPoint, DrumAutomationPreset,
    DrumAutomationTarget, DrumBusClipperPreset, DrumBusGluePreset, DrumBusPreset, DrumCompPreset,
    DrumDelayPreset, DrumEqPreset, DrumFactoryLevels, DrumFxDeviceSpec, DrumFxFamilies,
    DrumFxPreset, DrumKitSetup, DrumLaneChainPreset, DrumLaneLayer, DrumLanePreset,
    DrumLaneSidechainPreset, DrumLoopRole, DrumPresetError, DrumReverbPreset, DrumStep,
    DrumStyleLoop, DrumStylePreset, DrumStyleSfzStatus, DrumTapePreset, KitFamily, MAX_RATCHET,
    STEPS_PER_BAR, choke_groups, drum_bus_device_specs, drum_bus_device_specs_for_preset,
    drum_fx_device_specs, drum_fx_param_domain, drum_lane_device_specs,
    drum_room_return_device_spec, factory_drum_levels, factory_drum_style, factory_drum_style_ids,
    factory_drum_style_sfz_status, factory_drum_styles, factory_drum_styles_cached, kit_setup,
    lane_chain_generation_violations, uncovered_pattern_keys,
};
pub use error::TheoryError;
pub use genre::{
    GENRE_SOUND_RECIPES, GenreLibrary, GenreRule, GenreSoundRecipe, genre_sound_recipe,
};
pub use melody::{
    CHORD_TONE_WEIGHT_FLOOR, MELODY_LOWER_BOUND, MELODY_MAX_LEAP, MELODY_UPPER_BOUND, Melody,
    MelodyConstraints, MelodyNote, genre_melody, genre_melody_for, genre_melody_for_with,
    genre_melody_with, melody_over_chords,
};
pub use pitch::{Interval, NoteName, Pitch, PitchClass, note_to_hz, parse_pitch_class};
pub use progression::{
    ChordSpan, Degree, Meter, PPQ, Progression, RomanQuality, expand_progression,
};
pub use rhythm::{
    BEAT_WEIGHT, BeatGrouping, GridHit, MAX_METRIC_WEIGHT, MetricGrid, OFFBEAT_WEIGHT,
    STRONG_BEAT_WEIGHT, cells_per_bar, felt_beats_per_bar, grouped_metric_grid,
    grouped_swung_metric_grid, is_compound_meter, metric_grid, metric_weight,
    metric_weight_grouped, metric_weight_in,
};
pub use scale::{ChinesePentatonicMode, Scale, ScaleKind};
pub use swing::{
    BUILTIN_GROOVES, GrooveTemplate, ODD_METER_PATTERNS, OddMeterPattern, SWING_PERMILLE_MAX,
    SWING_PERMILLE_STRAIGHT, SwingPair, groove_template, quantize_onset, swung_onset_offset,
    swung_pair_span,
};
pub use voice_leading::{
    HarmonyColorStyle, VoiceLeadingResult, VoiceRange, VoicingConstraints, colorize_chord_pitches,
    realize, realize_three_voices,
};

/// SplitMix64 的规范乘子（Steele et al., 2014；公有领域算法）。
const SPLITMIX_GOLDEN_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

/// 把 `(seed, salt)` 折叠成 `0..=u64::MAX` 的确定性哈希。
#[must_use]
pub fn splitmix64(seed: u64, salt: u64) -> u64 {
    let mut z = seed
        .wrapping_add(salt.wrapping_mul(SPLITMIX_GOLDEN_GAMMA))
        .wrapping_add(SPLITMIX_GOLDEN_GAMMA);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// 用 `(rng_seed, salt)` 在 `0..count` 中确定性地挑一个下标。
#[must_use]
pub fn derive_index(rng_seed: u64, salt: u64, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    (splitmix64(rng_seed, salt) % count as u64) as usize
}

/// 用 `(rng_seed, salt)` 在闭区间 `[low, high]` 中确定性地挑一个整数。
#[must_use]
pub fn derive_range_i64(rng_seed: u64, salt: u64, low: i64, high: i64) -> i64 {
    if low >= high {
        return low;
    }
    let span = (i128::from(high) - i128::from(low) + 1) as u128;
    let offset = u128::from(splitmix64(rng_seed, salt)) % span;
    (i128::from(low) + offset as i128) as i64
}
