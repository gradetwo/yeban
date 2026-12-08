//! 电平口径的**再导出**：实现已上移到 `yeban-dsp`。[ARCH-UI-002, ROAD-M2-008]

pub use yeban_dsp::meter::{
    DEFAULT_PEAK_DECAY_DB_PER_SEC, DEFAULT_QUANTA_PER_SECOND, DEFAULT_RMS_TIME_CONSTANT_SEC,
    LevelDetector, LevelReading, MAX_LINEAR_MAGNITUDE, SILENCE_FLOOR_DBFS,
    TRUE_PEAK_LATENCY_SAMPLES, TRUE_PEAK_PHASES, TRUE_PEAK_TAPS, TruePeakDetector, dbfs,
    dbfs_clamped, sanitize_sample, supersedes,
};

pub use yeban_dsp::math::db_to_gain;
