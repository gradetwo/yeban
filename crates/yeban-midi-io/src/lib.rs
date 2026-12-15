//! 物理 MIDI 输入接入 —— `crates/yeban-midi-io` [`ADR-0006`]。

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod input;
pub mod output;

pub use input::{
    DEFAULT_EVENT_CAPACITY, JitterReading, MidiClockMessage, MidiClockTracker, MidiEvent,
    MidiEventReceiver, MidiEventSender, MidiInputError, MidiPortInfo, event_channel,
    jitter_reading,
};

#[cfg(feature = "midi-input")]
pub use input::{MidiInputSession, enumerate_input_ports, open_input};

pub use output::{
    LoopbackSink, MidiClockMaster, MidiOutputError, MidiOutputMessage, MidiOutputSink,
};

#[cfg(feature = "midi-output")]
pub use output::{MidiOutputSession, enumerate_output_ports, open_output, open_output_by_name};

/// 内部时间基准：**每四分音符 960 Tick**（[`MODEL-AST-001`]）。与源头
/// `yeban_model::PPQ`（ids.rs，u64）同值；本 crate 是无 yeban 依赖的叶子 crate，
/// 不为一个常量引入依赖，故保留字面量（u32 是本 crate 时间戳换算的口径）并在此交叉引用。
pub const PPQ: u32 = 960;

/// 微秒 → Tick 的换算分母（1 秒 ＝ 1,000,000 µs）。
const MICROS_PER_SECOND: u64 = 1_000_000;

/// ⭐ **把 `midir` 的原始时间戳换算成 960 PPQ 的 Tick**（⭐ 纯函数 ⇒ 无声卡也能判）。
#[must_use]
pub fn ticks_from_origin_us(now_us: u64, origin_us: u64, bpm: f64) -> u64 {
    if !bpm.is_finite() || bpm <= 0.0 {
        return u64::MAX;
    }
    let elapsed = now_us.saturating_sub(origin_us);
    #[allow(clippy::cast_precision_loss)]
    let ticks = (elapsed as f64) * (f64::from(PPQ)) * bpm / (MICROS_PER_SECOND as f64 * 60.0);
    if !ticks.is_finite() || ticks < 0.0 {
        return u64::MAX;
    }
    if ticks >= u64::MAX as f64 {
        return u64::MAX;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ticks = ticks.floor() as u64;
    ticks
}
