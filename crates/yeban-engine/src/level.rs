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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_level_is_literally_the_dsp_type() {
        let detector: yeban_dsp::meter::LevelDetector = LevelDetector::new();
        let reading: yeban_dsp::meter::LevelReading = detector.clone().analyze(&[0.5f32; 8]);
        let _: yeban_dsp::meter::TruePeakDetector = TruePeakDetector::new();
        assert!(reading.is_sane());

        let engine_sanitize: fn(f32) -> f32 = sanitize_sample;
        let dsp_sanitize: fn(f32) -> f32 = yeban_dsp::meter::sanitize_sample;
        assert!(core::ptr::fn_addr_eq(engine_sanitize, dsp_sanitize));

        let engine_dbfs: fn(f32) -> f32 = dbfs;
        let dsp_dbfs: fn(f32) -> f32 = yeban_dsp::meter::dbfs;
        assert!(core::ptr::fn_addr_eq(engine_dbfs, dsp_dbfs));

        let engine_clamped: fn(f32, f32) -> f32 = dbfs_clamped;
        let dsp_clamped: fn(f32, f32) -> f32 = yeban_dsp::meter::dbfs_clamped;
        assert!(core::ptr::fn_addr_eq(engine_clamped, dsp_clamped));

        let engine_supersedes: fn(u64, u64) -> bool = supersedes;
        let dsp_supersedes: fn(u64, u64) -> bool = yeban_dsp::meter::supersedes;
        assert!(core::ptr::fn_addr_eq(engine_supersedes, dsp_supersedes));

        const _: () = assert!(SILENCE_FLOOR_DBFS == yeban_dsp::meter::SILENCE_FLOOR_DBFS);
        const _: () = assert!(MAX_LINEAR_MAGNITUDE == yeban_dsp::meter::MAX_LINEAR_MAGNITUDE);
        const _: () =
            assert!(DEFAULT_QUANTA_PER_SECOND == yeban_dsp::meter::DEFAULT_QUANTA_PER_SECOND);
    }

    #[test]
    fn engine_level_module_has_no_second_implementation() {
        let source = include_str!("level.rs");
        let forbidden = [
            concat!("struct", " LevelDetector", " {"),
            concat!("struct", " LevelReading", " {"),
            concat!("struct", " TruePeakDetector", " {"),
            concat!("impl", " LevelDetector"),
            concat!("impl", " LevelReading"),
            concat!("impl", " TruePeakDetector"),
            concat!("fn", " sanitize_sample("),
            concat!("fn", " dbfs("),
            concat!("fn", " dbfs_clamped("),
            concat!("fn", " supersedes("),
            concat!("fn", " mean_of_squares("),
            concat!("const", " TRUE_PEAK_KERNEL"),
        ];
        for needle in forbidden {
            assert!(
                !source.contains(needle),
                "engine 的 level.rs 里出现了实现记号 `{needle}` —— 上移之后这里只允许 `pub use`"
            );
        }
        assert!(
            source.contains("pub use yeban_dsp::meter::"),
            "engine 的 level.rs 必须是 dsp 的再导出"
        );
    }

    #[test]
    fn the_forwarded_db_to_gain_is_literally_the_dsp_function() {
        let engine: fn(f32) -> f32 = db_to_gain;
        let dsp: fn(f32) -> f32 = yeban_dsp::math::db_to_gain;
        assert!(
            core::ptr::fn_addr_eq(engine, dsp),
            "引擎的 `db_to_gain` 必须就是 dsp 的那一份实现（函数指针地址相同）"
        );
        assert!(
            (db_to_gain(0.0) - 1.0).abs() < 1e-6,
            "0 dB 必须换域成乘子 1.0"
        );
        assert!(
            (db_to_gain(-6.020_6) - 0.5).abs() < 1e-3,
            "-6.0206 dB 必须换域成约 0.5"
        );
    }
}
