//! # yeban-render — 离线渲染与导出
#![forbid(unsafe_code)]
//!

#[allow(unused_macros)]
macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_return {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    ($res:expr, $ret:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

pub mod audio_clip_transform;
pub mod automation;
pub mod clip_source;
pub mod dither;
pub mod mastering;
pub use yeban_midi::midi;
pub mod engine_source;
pub use yeban_engine::routing::resolve_project_solo_audibility;

/// Returns whether an internal instrument parameter supports block-rate offline automation.
#[must_use]
pub fn is_automatable_instrument_param(name: &str) -> bool {
    yeban_engine::synth::SynthEngine::is_automatable_instrument_param(name)
}
pub mod flac;
pub mod inserts;
pub mod lossy;
pub mod pdc;
pub mod phase_align_auto;
pub mod plugin_effect;
pub mod plugin_hosting;
pub mod plugin_source;
pub mod render;
pub mod rf64;
pub mod rng;
/// 整曲多层可视化总览图 Phase 1：工程 → 离线总线音频（内存缓冲）→ dsp
pub mod song_overview;
pub mod sum;
pub use yeban_midi::vlq;
pub mod wav;
pub use yeban_dsp::loudness;
pub use yeban_dsp::pitch_bandlimit;
#[cfg(feature = "experimental-als-export")]
pub mod als;
#[cfg(any(
    feature = "experimental-logic-export",
    feature = "experimental-logic-import"
))]
pub mod logic;
#[cfg(feature = "experimental-logic-import")]
pub mod logic_read;
