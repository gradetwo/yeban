//! 电平口径的**再导出**：实现已上移到 `yeban-dsp`。[ARCH-UI-002, ROAD-M2-008]
//!
//! ## 这一层还剩什么
//!
//! **只剩 `pub use`。** 峰值、峰值保持（20 dB/s 指数释放）、块 RMS、平滑 RMS
//! （τ = 300 ms 一阶低通）、dBFS 换算、静音下限、`NaN`/`±∞` 钳位、`supersedes`
//! 取最新判据、以及 4× 真峰值检测器，全部住在 `yeban_dsp::meter`。
//!
//! 完整行为与冻结数值表由 `yeban_dsp::meter::tests` 唯一持有；本模块只保留
//! 类型/函数指针同一性与无第二实现守卫。

// 电平口径的唯一实现住在 yeban-dsp；这里只做转发（含真峰值能力）。
pub use yeban_dsp::meter::{
    DEFAULT_PEAK_DECAY_DB_PER_SEC, DEFAULT_QUANTA_PER_SECOND, DEFAULT_RMS_TIME_CONSTANT_SEC,
    LevelDetector, LevelReading, MAX_LINEAR_MAGNITUDE, SILENCE_FLOOR_DBFS,
    TRUE_PEAK_LATENCY_SAMPLES, TRUE_PEAK_PHASES, TRUE_PEAK_TAPS, TruePeakDetector, dbfs,
    dbfs_clamped, sanitize_sample, supersedes,
};

// **换域转发**（裁决 R55，自动化接线）：控制侧要把 `AutomationTarget::TrackVolume` 的
// **分贝**值换成音频线程增益槽位收的**线性乘子**。
pub use yeban_dsp::math::db_to_gain;
