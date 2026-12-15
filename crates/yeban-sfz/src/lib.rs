//! # yeban-sfz — SFZ v2 采样器

#![forbid(unsafe_code)]

pub mod control;
pub mod crossfade;
pub mod curve;
pub mod effect;
pub mod eg;
pub mod error;
pub mod instrument;
pub mod label;
pub mod lfo;
pub mod midi;
pub mod modulation;
pub mod notation;
pub mod parser;
pub mod pitch_eg;
pub mod playback;
pub mod sample_roots;
pub mod velocity;
pub mod voice_pool;

/// 内存正弦回退样本来源的统一文案（440 Hz 探测/回退音）：app 与 mcp 的
/// 报告行共用，单点登记在此，两侧别名，不各写一份。
pub const IN_MEMORY_SINE_SOURCE: &str = "in-memory-sine(440Hz)";

pub use control::{
    MAX_CC_DEFAULT_INDEX, MAX_CC_DEFAULT_VALUE, parse_set_cc_name, parse_set_hdcc_name,
};
pub use crossfade::{Crossfade, XfAxis, XfCurve, XfDirection, XfRange, fade_in, fade_out};
pub use curve::{Curve, CurvePoint, MAX_BUILT_IN_CURVE_INDEX, MAX_CURVE_INDEX};
pub use effect::{Effect, EffectBus, MAX_AUX_BUS, MAX_DSP_ORDER, MAX_FX_BUS, SEND_COUNT};
pub use error::SfzError;
pub use instrument::{
    AMP_KEYCENTER_DEFAULT, AMP_KEYTRACK_DEFAULT, AMP_KEYTRACK_MAX, AMP_KEYTRACK_MIN,
    AMP_RANDOM_MAX_DB, AMP_RANDOM_MIN_DB, BEND_DOWN_DEFAULT_CENTS, BEND_RANGE_MAX_CENTS,
    BEND_UP_DEFAULT_CENTS, CcGate, FIL_KEYCENTER_DEFAULT, FIL_KEYTRACK_DEFAULT, FIL_KEYTRACK_MAX,
    FIL_KEYTRACK_MIN, FIL_TYPE_DEFAULT, FIL_VELTRACK_DEFAULT, FIL_VELTRACK_MAX, FIL_VELTRACK_MIN,
    FilterType, HIRAND_DEFAULT, Instrument, KeycenterSpelling, KeyswitchGate, LORAND_DEFAULT,
    LoopMode, NotePolyphony, OFF_CURVE_DEFAULT, OFF_SHAPE_DEFAULT, OFF_TIME_DEFAULT_SECONDS,
    OffMode, PAN_FAMILY_MAX, PAN_FAMILY_MIN, PITCH_BEND_CENTER, PITCH_KEYTRACK_DEFAULT,
    PlayDirection, Polyphony, RESONANCE_DEFAULT_DB, RESONANCE_MAX_DB, RESONANCE_MIN_DB,
    RT_DECAY_MAX_DB, Region, RegionQuery, SampleEnd, Trigger, TriggerEvent, amp_random_gain,
    offset_random_shift, rt_decay_gain, trigger_rand,
};
pub use label::{Labels, MAX_CC_LABEL_INDEX, parse_cc_label_name};
pub use lfo::{GenericLfo, LfoCcMod, LfoWave, V1Lfo};
pub use midi::{MidiOpcode, MidiSection};
pub use notation::{
    NotationDetection, NotationEvidence, NotationMissReason, detect_notation_shift,
};
pub use parser::{
    Header, IncludeBase, IncludeHit, IncludeIssue, IncludeIssueKind, IncludeResolution,
    IncludeResolver, OpcodeValue, ParseLimits, SfzSource, Warning, parse_f32, parse_int,
    parse_note, parse_sources, parse_sources_with_external_shift, parse_text,
    parse_text_with_external_shift,
};
pub use pitch_eg::{PitchEg, PitchEgSource};
pub use playback::{
    FALLBACK_SAMPLE_RATE, LoopWindow, PlaybackSpec, RegionPlay, RenderRates, SampleSpan,
    filter_cutoff_hz, keytrack_gain_factor,
};
pub use velocity::{
    AMP_VELTRACK_DEFAULT, AMP_VELTRACK_LINEAR, AMP_VELTRACK_MAX, AMP_VELTRACK_MIN,
    MAX_VELCURVE_AMPLITUDE, MAX_VELCURVE_INDEX, MIN_VELCURVE_AMPLITUDE, MIN_VELCURVE_INDEX,
    VelocityCurve, veltrack_gain, veltrack_linear_gain,
};
pub use voice_pool::{
    DEFAULT_VOICE_CAPACITY, MAX_VOICE_CAPACITY, NoteOnOutcome, SILENT_DBFS, STEAL_FADE_FLOOR,
    STEAL_FADE_MILLIS, StealFade, VoiceHandle, VoiceInfo, VoicePool, VoiceStage,
};
