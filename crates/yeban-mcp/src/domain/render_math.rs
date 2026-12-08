//! `yeban_render_master` 的**零第三方依赖纯逻辑**：时间轴换算、峰值归一化、

/// tick → 帧（四舍五入到最近帧；**唯一实现在** [`yeban_model::time_math::ticks_to_frames`]）。
#[must_use]
pub fn ticks_to_frames(end_tick: u64, ppq: u64, bpm: f64, sample_rate: u32) -> u64 {
    yeban_model::time_math::ticks_to_frames(end_tick, bpm, ppq, sample_rate).unwrap_or(0)
}

/// tick → 帧（读传入的 [`yeban_model::time_math::TempoMap`]）。
#[must_use]
pub fn frames_at_tick(
    tick: u64,
    ppq: u64,
    tempo: &yeban_model::time_math::TempoMap,
    sample_rate: u32,
) -> u64 {
    tempo.frames_at_tick(tick, ppq, sample_rate).unwrap_or(0)
}

/// 峰值（最大绝对值）。
#[must_use]
pub fn peak_of(samples: &[f32]) -> f32 {
    let mut peak = 0.0f32;
    for &sample in samples {
        if sample.is_finite() {
            let magnitude = sample.abs();
            if magnitude > peak {
                peak = magnitude;
            }
        }
    }
    peak
}

/// 峰值归一化的增益：`target / peak`。
#[must_use]
pub fn normalize_gain(peak: f32, target: f32) -> f32 {
    if !peak.is_finite() || !target.is_finite() || peak <= 0.0 || target <= 0.0 {
        return 1.0;
    }
    target / peak
}

/// 原地乘增益。
pub fn scale_in_place(samples: &mut [f32], gain: f32) {
    for sample in samples.iter_mut() {
        *sample *= gain;
    }
}

/// 会被 **24-bit 量化器钳住**的样本数（#175 坑⑧：削波必须**可见**）。
#[must_use]
pub fn clipped_sample_count(samples: &[f32]) -> u64 {
    samples
        .iter()
        .filter(|sample| sample.is_finite() && sample.abs() > 1.0)
        .count() as u64
}

/// ⭐ `#225`：削波时建议的 **trim 量**（dB；负值 = 减增益，`0.0` = 不需要减）。
#[must_use]
pub fn suggested_trim_db(basis_db: f32) -> f32 {
    if !basis_db.is_finite() || basis_db <= 0.0 {
        return 0.0;
    }
    let trimmed = (basis_db * 2.0).ceil() / 2.0;
    if trimmed <= 0.0 { 0.0 } else { -trimmed }
}

/// 线性幅度 → dBFS（`20 * log10(amplitude)`）。
#[must_use]
pub fn amplitude_dbfs(amplitude: f32) -> Option<f32> {
    if amplitude.is_finite() && amplitude > 0.0 {
        Some(20.0 * libm::log10f(amplitude))
    } else {
        None
    }
}

/// 线性起音 / 释音包络（`(0, 1]`，区间外为 `0`）。
#[must_use]
pub fn envelope(offset: i64, length: i64, attack_frames: i64, release_frames: i64) -> f32 {
    if length <= 0 || offset < 0 || offset >= length {
        return 0.0;
    }
    let attack = attack_frames.clamp(0, length);
    let release = release_frames.clamp(0, length);
    let rising = if attack == 0 {
        1.0
    } else {
        (offset + 1) as f32 / attack as f32
    };
    let remaining = length - offset; // >= 1
    let falling = if release == 0 {
        1.0
    } else {
        remaining as f32 / release as f32
    };
    rising.min(falling).min(1.0)
}

/// 毫秒 → 帧数（起音/释音时长用），**半值向上**取整。
#[must_use]
pub fn ms_to_frames(ms: u32, sample_rate: u32) -> i64 {
    (i64::from(ms) * i64::from(sample_rate) + 500) / 1000
}

/// 音符的绝对帧区间 `[start, end)`（半开）。
#[must_use]
pub fn note_frame_span(
    start_tick: u64,
    duration_ticks: u64,
    micro_timing_ticks: i64,
    ppq: u64,
    bpm: f64,
    sample_rate: u32,
) -> (i64, i64) {
    note_frame_span_with_tempo(
        start_tick,
        duration_ticks,
        micro_timing_ticks,
        ppq,
        &yeban_model::time_math::TempoMap::constant(bpm),
        sample_rate,
    )
}

/// 同 [`note_frame_span`]，但 tick → 帧读 `tempo`（空表与本函数逐位相同）。
#[must_use]
pub fn note_frame_span_with_tempo(
    start_tick: u64,
    duration_ticks: u64,
    micro_timing_ticks: i64,
    ppq: u64,
    tempo: &yeban_model::time_math::TempoMap,
    sample_rate: u32,
) -> (i64, i64) {
    let shifted = i128::from(start_tick) + i128::from(micro_timing_ticks);
    let clamped = if shifted <= 0 {
        0
    } else {
        u64::try_from(shifted).unwrap_or(u64::MAX)
    };
    let start = frames_at_tick(clamped, ppq, tempo, sample_rate);
    let end_tick = clamped.saturating_add(duration_ticks.max(1));
    let end = frames_at_tick(end_tick, ppq, tempo, sample_rate);
    (
        saturating_i64(start),
        saturating_i64(end.max(start.saturating_add(1))),
    )
}

/// `u64` → `i64` 的饱和转换（帧数上限远小于 `i64::MAX`，这里是防御性写法）。
#[must_use]
fn saturating_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// `days`（1970-01-01 起）→ 民用日期 `(年, 月, 日)`。
#[must_use]
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097; // [0, 146096]
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = (if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Unix 毫秒 → UTC 民用时间 `(年, 月, 日, 时, 分, 秒)`。
#[must_use]
pub fn civil_from_unix_ms(ms: u64) -> (i64, u32, u32, u32, u32, u32) {
    let total_seconds = saturating_i64(ms / 1000);
    let days = total_seconds.div_euclid(86_400);
    let remainder = total_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    (
        year,
        month,
        day,
        (remainder / 3_600) as u32,
        ((remainder % 3_600) / 60) as u32,
        (remainder % 60) as u32,
    )
}

/// BWF `OriginationDate` / `OriginationTime` 的 ASCII 口径 `(YYYY-MM-DD, HH:MM:SS)`。
#[must_use]
pub fn bext_stamp(unix_ms: u64) -> (String, String) {
    let (year, month, day, hour, minute, second) = civil_from_unix_ms(unix_ms);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{hour:02}:{minute:02}:{second:02}"),
    )
}

/// 缺省输出文件名规则：`<工程文件 stem>.master.<format>`。
#[must_use]
pub fn default_output_file_name(stem: &str, format: &str) -> String {
    format!("{stem}.master.{format}")
}
