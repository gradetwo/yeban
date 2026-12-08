//! `yeban_render_master` 的**零第三方依赖纯逻辑**：时间轴换算、峰值归一化、
//! 包络、日历换算与输出命名。
//!
//! ## 为什么单独一个模块
//!
//! 本 crate 一旦依赖 `yeban-render`（rayon/hound/midly）就不能在本机编译
//! （`run-gates.sh crate yeban-mcp` 的纪律），而"最容易写错、又完全不依赖任何第三方
//! crate"的正是这些算术。把它们抽到这里，就能用
//!
//! ```text
//! rustc --edition 2024 --test -D warnings crates/yeban-mcp/verify/render_pure.rs
//! ```
//!
//! 在本机**真的执行**（与 `crates/yeban-render/verify/pure_modules.rs` 同一手法：
//! `#[path]` 引入**真实源文件**，不是抄一份会漂移的副本）。
//!
//! ## tick ↔ 帧的唯一实现都不在本模块（`#247` 正向、`#248` 反向）
//!
//! [`ticks_to_frames`] 只是 [`yeban_model::time_math::ticks_to_frames`] 的
//! **`None → 0` 适配器**：算式（先算 `samples_per_tick = 60 × sr / (bpm × ppq)`，
//! 再乘 tick 并 `round`）只有模型层一份。反向的「帧 → tick（向上取整）」自
//! `#248` 起由调用方**直接调用** [`yeban_model::time_math::frames_to_ticks_ceil`]，
//! 本模块**不再持有**第二份 `ceil` 算式（`#247` 时它还是一条逐字同式的副本）。
//! 验证脚手架（`verify/render_pure.rs`）用 `extern crate self as yeban_model`
//! ＋ `#[path]` 引入模型层的真实源文件，因此两个方向在裸 `rustc` 下同样可执行。
//!
//! 本模块其余算术仍只用 `+ - * /` 与
//! `f64::round`。[IEEE 754] 把 `round` 指定为 `roundToIntegralTiesAway` —— 它不是
//! 超越函数，在所有符合 IEEE 754 的目标上逐位相同。需要 `sin`/`powf`/`cos` 的地方
//! （振荡器、等程律频率、等功率声相）留在 [`super::render`]，统一走 `libm`
//! [ARCH-DET-001]。
//!
//! [IEEE 754]: https://en.wikipedia.org/wiki/IEEE_754

/// tick → 帧（四舍五入到最近帧；**唯一实现在** [`yeban_model::time_math::ticks_to_frames`]）。
///
/// 本函数只做 **`None → 0` 的哨兵适配**：病态输入（`ppq == 0`、`bpm <= 0`、
/// 非有限 `bpm`、采样率 0）在模型层返回 `None`，这里映射成 `0` —— 调用方随后会
/// 把它当成"没有可渲染内容"（`RENDER_FAILED`），而不是悄悄渲染一段垃圾长度。
/// `tick == 0` 仍然返回 `0`（合法的零帧，不是病态）。
///
/// ⚠ `#247` 之前这里是一份**独立的**浮点算式
/// （`tick × 60 / ppq / bpm × sr`）：与引擎的
/// `tick × (60 × sr / (bpm × ppq))` 代数等价、浮点求值不等价，在 44.1 kHz 上
/// 实测 **118 处**一帧级分歧。第一例 `bpm=60, ppq=960, sr=44100, tick=168`：
/// 旧实现 **7717**、引擎 **7718**。收口后本函数用模型层的求值顺序，因此这一例
/// 现在给出 **7718**；48/96 kHz 上两种顺序逐位相同，读数不变。
#[must_use]
pub fn ticks_to_frames(end_tick: u64, ppq: u64, bpm: f64, sample_rate: u32) -> u64 {
    yeban_model::time_math::ticks_to_frames(end_tick, bpm, ppq, sample_rate).unwrap_or(0)
}

/// tick → 帧（读传入的 [`yeban_model::time_math::TempoMap`]）。
///
/// 空表走 [`ticks_to_frames`] 的同一条恒定 BPM 路径（逐位相同）；非空走模型层的
/// 分段常速换算（`#339`，[ADR-0021]）。`None` 仍映射成 `0`（与 [`ticks_to_frames`]
/// 同一个哨兵口径）。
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
///
/// 非有限样本**不计入**：`NaN` 参与比较会让"全零 ⇒ 峰值 0"这条边界失效，
/// 而"全零信号"正是 `normalize` 必须如实处理的边界。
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
///
/// `peak <= 0`（**全零信号**）或任一输入非有限 ⇒ `1.0`（即"不改动任何样本"）。
/// 这不是"归一化失败"，是归一化对全零信号的**定义**：把 0 放大到任何目标都是
/// 在制造一个不存在的信号。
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
///
/// ## 量什么、单位是什么
///
/// 对象 = 抖动 / 量化**之前**的浮点母带（`RenderArtifact` 写进容器的正是它）；
/// 单位 = **样本个数**（不是帧数、不是声道数）。判据是 `|sample| > 1.0`
/// （严格大于）：
///
/// - `1.0` / `-1.0` 恰好落在 PCM 满量程的端点（`quantize_i24(1.0) == 8_388_607`、
///   `quantize_i24(-1.0) == -8_388_608`），它们**不需要**钳位；
/// - `|sample| > 1.0` 的样本会被 `clamp_i32` 压到端点 —— 那就是削波，波形顶部变平。
///
/// 非有限样本（`NaN`）不计入：本渲染链不产出它们，且 `NaN > 1.0` 为假，不会制造假读数。
///
/// ## 为什么这个读数必须存在（实测）
///
/// #174 实测：响应里 `peak.before = 1.5748`，而写出的文件里 **6134 个样本**被钳在
/// `±1.0` —— 调用方无法从"峰值 1.5748"这个数推出"有多少个样本真的被削平了"。
#[must_use]
pub fn clipped_sample_count(samples: &[f32]) -> u64 {
    samples
        .iter()
        .filter(|sample| sample.is_finite() && sample.abs() > 1.0)
        .count() as u64
}

/// ⭐ `#225`：削波时建议的 **trim 量**（dB；负值 = 减增益，`0.0` = 不需要减）。
///
/// ## 公式（逐字，响应里的 `suggestedTrimDbFormula` 就是这一行）
///
/// ```text
/// suggestedTrimDb = -(ceil(truePeakDbtp * 2) / 2)
/// ```
///
/// 语义：把真峰值**向上取整到 0.5 dB 的整数倍**再取负 ⇒ 按这个量减增益后
/// `truePeakDbtp <= 0`（不会差 0.1 dB 又削一次），且**最多多减 0.5 dB**
/// （不会把一段只过载 0.2 dB 的母带砍掉 1 dB）。
///
/// ## 为什么是「向上」而不是四舍五入
///
/// 四舍五入没有保证：`truePeakDbtp = 5.44` 会给出 `5.5`（够），但 `5.46` 会给出
/// `5.5`（**不够**）。`ceil(x * 2) / 2 >= x` 对所有有限 `x` 成立，才是"按这个量减
/// 之后不削波"的保证。
///
/// 非有限值与 `<= 0` 的输入返回 `0.0`（不需要 trim）—— 这一条让"没有削波"
/// 与"测不出真峰值"都不会被翻译成一个正数（那是**提升**增益，语义正好相反）。
///
/// 判据：`render_math.rs` 的 `suggested_trim_is_ceiled_to_half_a_db` 与
/// `tests/render_master.rs` 的
/// `a_clipping_master_gets_a_clipping_warning_with_a_trim_suggestion`（后者在真实响应上验算
/// 同一个公式）。
#[must_use]
pub fn suggested_trim_db(basis_db: f32) -> f32 {
    if !basis_db.is_finite() || basis_db <= 0.0 {
        return 0.0;
    }
    let trimmed = (basis_db * 2.0).ceil() / 2.0;
    if trimmed <= 0.0 { 0.0 } else { -trimmed }
}

/// 线性幅度 → dBFS（`20 * log10(amplitude)`）。
///
/// 返回 `None` 而不是 `-inf`：`0`（静音）与"测不出"在 JSON 里都写成 `null`，
/// ⛔ 不写 `-Infinity`（JSON 没有它）也⛔ 不写 `0 dBFS`（那是满量程，语义相反）。
///
/// ⚠ 这里用 `libm::log10f`（纯 Rust 实现）而不是宿主 `log10f`：同一份工程在
/// 不同平台上必须给出同一个读数 [ARCH-DET-001]。`libm` 已在依赖里（见
/// `crates/yeban-mcp/Cargo.toml` 的那条注释），本模块此前"只允许 `+ - * /` 与
/// `round`"的口径**不适用于本函数** —— 它不参与 bit-exact 渲染，只把已经算完的
/// 峰值换个单位报出来；判据只钉住"单调 + 边界"，不钉住 LSB。
#[must_use]
pub fn amplitude_dbfs(amplitude: f32) -> Option<f32> {
    if amplitude.is_finite() && amplitude > 0.0 {
        Some(20.0 * libm::log10f(amplitude))
    } else {
        None
    }
}

/// 线性起音 / 释音包络（`(0, 1]`，区间外为 `0`）。
///
/// `offset` 是相对音符起点的帧偏移，`length` 是音符总帧数。
/// 起音与释音都是**线性**的：不需要超越函数，且在任何采样率下逐位可复现。
///
/// 取 `gain = min((offset+1)/attack, remaining/release, 1)`，其中
/// `attack = min(attack_frames, length)`、`release = min(release_frames, length)`。
/// 用 `offset+1` 而不是 `offset`：**极短音符**（`length == 1`）如果不这样写，
/// 起音系数恒为 0, 整个音符会被静音 —— 那不是"包络"，那是丢音。
/// `length` 落在分母上时 `release` 也被夹到 `length`，因此增益恒在 `(0, 1]`。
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
///
/// 整数运算而不是 `(sample_rate / 1000) * ms`：后者在 44.1 kHz 上会把
/// 1 秒算成 44 000 帧（差 100 帧），而"1 秒 = 采样率那么多帧"是母带长度的基线。
#[must_use]
pub fn ms_to_frames(ms: u32, sample_rate: u32) -> i64 {
    (i64::from(ms) * i64::from(sample_rate) + 500) / 1000
}

/// 音符的绝对帧区间 `[start, end)`（半开）。
///
/// 时钟口径：`placement.start_tick + note.start_tick + micro_timing_ticks`，
/// 三者相加后**夹到 `>= 0`**（微时值可以让第一个音符落到时间轴之前，
/// 那时它应当从第 0 帧开始而不是回绕成天文数字）。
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
    // `start` 是**饱和**过的帧数（[`ticks_to_frames`] 的 `frames >= u64::MAX as f64`
    // 分支返回 `u64::MAX`）⇒ "至少 1 帧"这条下界必须用饱和加法表达。
    // 写成 `start + 1` 时 `start == u64::MAX` 会**整数溢出 panic**；工具参数
    // （`yeban_edit_notes` 的 `note.startTick` / `placement.startTick`）能取到
    // 让 `placement.start_tick + note.start_tick >= 737869762948382017` 的值
    // ⇒ 随后一次 `yeban_render_master` 不是返回 `RENDER_FAILED`，而是把进程打死。
    // 姊妹函数 `render_clip_math::clip_frame_span` 一直是 `start.saturating_add(1)`。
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
///
/// Howard Hinnant 的 `civil_from_days`：纯整数运算、无时区数据库、无闰年表，
/// 因此不需要任何第三方日期库（也就没有多一份依赖要审计）。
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
///
/// 规则只有一处（这里），因为它同时出现在 `dryRun` 预览与真调用里 ——
/// 两份实现必然漂移，而"预览的路径不是真写出的路径"是最难查的一类缺陷。
#[must_use]
pub fn default_output_file_name(stem: &str, format: &str) -> String {
    format!("{stem}.master.{format}")
}
