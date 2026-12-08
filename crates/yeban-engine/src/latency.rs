//! `BASELINE-005`（音频硬件往返时延，目标 `≤ 5.5 ms`）的**机器**那一半：

/// `BASELINE-005` 的门禁编号（写进 `BENCH baseline=005` 行）。
pub const BASELINE_ID: &str = "BASELINE-005";

/// 机器可读行的 `baseline=` 字段值（与 [`BASELINE_ID`] 的数字部分同源）。
pub const BASELINE_NUMBER: &str = "005";

/// 规范目标：音频硬件往返时延 `≤ 5.5 ms`
pub const TARGET_ROUNDTRIP_MS: f64 = 5.5;

/// 流方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// 采集（ADC → 内存）。
    Input,
    /// 回放（内存 → DAC）。
    Output,
}

impl Direction {
    /// 机器可读字段里的写法。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
        }
    }
}

/// 读数的**证据等级**。它决定 [`verdict_for`] 能给出什么结论。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// 只有设备报告的标称量（缓冲帧数、采样率）与 CPU 侧回调抖动。
    NominalOnly,
    /// 有回环证据（物理输出→输入回环，或厂商 API 给出的硬件时延读数）。
    LoopbackMeasured,
}

impl Evidence {
    /// 机器可读字段里的写法。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NominalOnly => "nominal-only",
            Self::LoopbackMeasured => "loopback-measured",
        }
    }
}

/// `BASELINE-005` 的判定结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// **真·实测达标**（有回环证据且 ≤ [`TARGET_ROUNDTRIP_MS`]）。
    WithinTarget,
    /// **真·实测超目标**（有回环证据且 > [`TARGET_ROUNDTRIP_MS`]）。
    OverTarget,
    /// 有设备、但**没有回环证据** ⇒ 往返时延无法判定。**这不是达标，也不是不达标。**
    UnmeasurableWithoutLoopback,
    /// 本环境**没有音频设备**（托管 CI runner 的常态）⇒ 什么都没测到。**这不是达标。**
    NoDevice,
}

impl Verdict {
    /// 机器可读字段里的写法。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WithinTarget => "within-target",
            Self::OverTarget => "over-target",
            Self::UnmeasurableWithoutLoopback => "unmeasurable-without-loopback",
            Self::NoDevice => "no-device",
        }
    }

    /// 这个判定是否等于"已经证明达标"。
    #[must_use]
    pub const fn is_pass(self) -> bool {
        matches!(self, Self::WithinTarget)
    }
}

/// 退出码：**实测**达标。
pub const EXIT_WITHIN_TARGET: u8 = 0;
/// 退出码：**实测**超目标。
pub const EXIT_OVER_TARGET: u8 = 1;
/// 退出码：命令行用法错误。
pub const EXIT_USAGE: u8 = 2;
/// 退出码：本环境没有音频设备（**"没测到"，不是"达标"**）。
pub const EXIT_NO_DEVICE: u8 = 3;
/// 退出码：有设备但没有回环证据 ⇒ 往返时延不可判定（**不是"达标"**）。
pub const EXIT_UNMEASURABLE: u8 = 4;
/// 退出码：工具**未启用**（编译时关掉了 `device` feature ⇒ 本机轻量变体）。
pub const EXIT_TOOL_DISABLED: u8 = 5;

/// "无设备"的精确文案。判据对着它断言（**不许**被改写成"0 ms"或"通过"）。
pub const NO_DEVICE_REASON: &str = "no audio device reported by this host: nothing was measured, \
this is NOT a pass and NOT 0 ms";

/// "有设备但无回环"的精确文案。
pub const NO_LOOPBACK_REASON: &str = "no loopback evidence in this invocation: cpal 0.18.2 has no \
explicit latency query API, and although each callback carries a host-computed playback/capture \
instant that we DO report, that is a driver-side prediction, not an acoustic DAC-ADC roundtrip. \
The `--loopback` leg CAN supply real evidence (a linear chirp matched-filtered over the input \
capture); without `--loopback` - or when it does not detect the chirp - the roundtrip stays \
unmeasured";

/// 输出侧驱动时延的推导口径（进机器可读行，让读数字的人知道这个数**是从哪来的**）。
pub const DRIVER_OUT_LATENCY_SOURCE: &str = "playback_minus_callback";

/// 输入侧驱动时延的推导口径。
pub const DRIVER_IN_LATENCY_SOURCE: &str = "callback_minus_capture";

/// 主机**不报**驱动时延（`playback == callback`）时的字段值。
pub const DRIVER_LATENCY_UNREPORTED: &str = "unreported-or-zero";

/// 标称单方向时延（毫秒）= `buffer_frames / sample_rate_hz * 1000`。
#[must_use]
pub fn nominal_ms(buffer_frames: u32, sample_rate_hz: u32) -> Option<f64> {
    if sample_rate_hz == 0 {
        return None;
    }
    Some(f64::from(buffer_frames) * 1000.0 / f64::from(sample_rate_hz))
}

/// **最近秩（nearest-rank）**百分位：对**已升序**的切片取第 `ceil(p/100·n)` 个元素。
#[must_use]
pub fn percentile_nearest_rank(sorted_ms: &[f64], percentile: f64) -> Option<f64> {
    if sorted_ms.is_empty() || !percentile.is_finite() {
        return None;
    }
    let clamped = percentile.clamp(0.0, 100.0);
    let n = sorted_ms.len();
    let rank = (((clamped / 100.0) * n as f64).ceil()).max(1.0) as usize;
    Some(sorted_ms[rank.saturating_sub(1).min(n - 1)])
}

/// 回调调度抖动统计（**CPU 侧**，全部单位毫秒）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JitterStats {
    /// 参与统计的回调间隔个数。
    pub samples: usize,
    /// 标称回调周期 = `buffer_frames / sample_rate`。
    pub nominal_period_ms: f64,
    /// 偏差（`|实际间隔 − 标称周期|`）的中位数。
    pub p50_ms: f64,
    /// 偏差的 p99。
    pub p99_ms: f64,
    /// 偏差的最大值。
    pub max_ms: f64,
    /// 偏差的算术平均 —— **单独一个字段**，就是为了让"用均值冒充 p99"这件事
    pub mean_ms: f64,
}

/// 由一串回调到达间隔（纳秒）算抖动统计。
#[must_use]
pub fn jitter_stats(intervals_ns: &[u64], nominal_period_ns: u64) -> Option<JitterStats> {
    if intervals_ns.is_empty() {
        return None;
    }
    let nominal = nominal_period_ns as f64;
    let mut deviations: Vec<f64> = Vec::with_capacity(intervals_ns.len());
    let mut sum = 0.0_f64;
    for &interval in intervals_ns {
        let deviation = ((interval as f64) - nominal).abs();
        sum += deviation;
        deviations.push(deviation);
    }
    deviations.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
    let n = deviations.len();
    let p50 = percentile_nearest_rank(&deviations, 50.0)?;
    let p99 = percentile_nearest_rank(&deviations, 99.0)?;
    let max = *deviations.last()?;
    Some(JitterStats {
        samples: n,
        nominal_period_ms: nominal / 1_000_000.0,
        p50_ms: p50 / 1_000_000.0,
        p99_ms: p99 / 1_000_000.0,
        max_ms: max / 1_000_000.0,
        mean_ms: sum / n as f64 / 1_000_000.0,
    })
}

/// 一串毫秒读数的分布（**不是**相对某个周期的偏差，与 [`JitterStats`] 区分开）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MsDistribution {
    /// 参与统计的样本个数。
    pub samples: usize,
    /// 中位数。
    pub p50_ms: f64,
    /// p99。
    pub p99_ms: f64,
    /// 最大值。
    pub max_ms: f64,
    /// 算术平均。
    pub mean_ms: f64,
}

/// 由一串**纳秒读数**算毫秒分布（最近秩百分位，口径与 [`percentile_nearest_rank`] 同源）。
#[must_use]
pub fn distribution_ms(values_ns: &[u64]) -> Option<MsDistribution> {
    if values_ns.is_empty() {
        return None;
    }
    let mut values: Vec<f64> = values_ns
        .iter()
        .map(|value| *value as f64 / 1_000_000.0)
        .collect();
    let sum: f64 = values.iter().sum();
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
    let n = values.len();
    Some(MsDistribution {
        samples: n,
        p50_ms: percentile_nearest_rank(&values, 50.0)?,
        p99_ms: percentile_nearest_rank(&values, 99.0)?,
        max_ms: *values.last()?,
        mean_ms: sum / n as f64,
    })
}

/// 判断一个驱动侧时延分布是不是"主机压根没报"（所有样本都恰好是 0）。
#[must_use]
pub fn driver_latency_unreported(distribution: &MsDistribution) -> bool {
    distribution.max_ms == 0.0
}

/// 把设备数 / 证据等级 / 实测往返数变成判定。
#[must_use]
pub fn verdict_for(
    device_count: usize,
    evidence: Evidence,
    measured_roundtrip_ms: Option<f64>,
) -> Verdict {
    if device_count == 0 {
        return Verdict::NoDevice;
    }
    match (evidence, measured_roundtrip_ms) {
        (Evidence::LoopbackMeasured, Some(ms)) if ms.is_finite() => {
            if ms <= TARGET_ROUNDTRIP_MS {
                Verdict::WithinTarget
            } else {
                Verdict::OverTarget
            }
        }
        _ => Verdict::UnmeasurableWithoutLoopback,
    }
}

/// 判定 → 退出码。
#[must_use]
pub const fn exit_code_for(verdict: Verdict, allow_unmeasurable: bool) -> u8 {
    match verdict {
        Verdict::WithinTarget => EXIT_WITHIN_TARGET,
        Verdict::OverTarget => EXIT_OVER_TARGET,
        Verdict::NoDevice => {
            if allow_unmeasurable {
                EXIT_WITHIN_TARGET
            } else {
                EXIT_NO_DEVICE
            }
        }
        Verdict::UnmeasurableWithoutLoopback => {
            if allow_unmeasurable {
                EXIT_WITHIN_TARGET
            } else {
                EXIT_UNMEASURABLE
            }
        }
    }
}

/// 枚举到的一个端点（输入或输出）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceReport {
    /// 枚举序号（仅用于让人对上号）。
    pub index: usize,
    /// 这个端点是输入还是输出。
    pub direction: Direction,
    /// 设备显示名。
    pub name: String,
    /// 驱动名（cpal 的 `DeviceDescription::driver`；后端不提供时 `None`）。
    pub driver: Option<String>,
    /// 连接/接口类型（`USB` / `Built-in` / …；后端不提供时 `None`）。
    pub interface: Option<String>,
    /// 默认配置的通道数。
    pub default_channels: Option<u16>,
    /// 默认配置的采样率。
    pub default_sample_rate: Option<u32>,
    /// 默认配置的采样格式名。
    pub default_sample_format: Option<String>,
    /// 设备报告的**最小**缓冲帧数（`SupportedBufferSize::Range` 时）。
    pub buffer_min_frames: Option<u32>,
    /// 设备报告的**最大**缓冲帧数。
    pub buffer_max_frames: Option<u32>,
    /// 后端**不报**缓冲区间（`SupportedBufferSize::Unknown`）。
    pub buffer_range_unknown: bool,
    /// 打开流之后后端报告的**实际**缓冲帧数（`DeviceTrait::buffer_size()`）。
    pub buffer_frames_reported: Option<u32>,
}

/// 一个方向的标称时延读数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NominalReport {
    /// 方向。
    pub direction: Direction,
    /// 用到的缓冲帧数。
    pub buffer_frames: u32,
    /// 采样率。
    pub sample_rate_hz: u32,
    /// 标称时延（毫秒）。
    pub latency_ms: f64,
}

/// 一个方向真正跑过流之后的回调统计。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CallbackReport {
    /// 方向。
    pub direction: Direction,
    /// 回调总次数（含第一次，第一次没有间隔可比）。
    pub callbacks: usize,
    /// 后端错误回调次数（只自增，不打印 [红线 7]）。
    pub backend_errors: u64,
    /// 抖动统计；一次间隔都没采到（或只采到一次回调）时为 `None`。
    pub stats: Option<JitterStats>,
    /// **主机报告的驱动侧时延**分布：
    pub driver_latency: Option<MsDistribution>,
}

/// 一次完整运行的报告：**有设备/没设备、有回环/没回环都走这一个类型**。
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// 读数标签（进 `BENCH label=`）。
    pub label: String,
    /// 请求的缓冲帧数（规范口径是 64）。
    pub requested_frames: u32,
    /// 目标毫秒数（[`TARGET_ROUNDTRIP_MS`]）。
    pub target_ms: f64,
    /// 枚举到的端点。
    pub devices: Vec<DeviceReport>,
    /// 标称时延读数（帧数未知时不产出条目 ⇒ 也就不会在行里出现数字）。
    pub nominals: Vec<NominalReport>,
    /// 回调统计。
    pub callbacks: Vec<CallbackReport>,
    /// 证据等级。
    pub evidence: Evidence,
    /// **实测**往返时延：**默认腿**恒为 `None`（且**不许**被标称值填上）；
    pub measured_roundtrip_ms: Option<f64>,
    /// 额外的人类可读备注（**不**进机器可读行）。
    pub notes: Vec<String>,
}

impl Report {
    /// 枚举到的端点数。0 ⇒ [`Verdict::NoDevice`]。
    #[must_use]
    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    /// 判定（**唯一**的判定入口）。
    #[must_use]
    pub fn verdict(&self) -> Verdict {
        verdict_for(
            self.device_count(),
            self.evidence,
            self.measured_roundtrip_ms,
        )
    }

    /// `measured_roundtrip_ms=` 字段的值：数值或字面 `none`。
    #[must_use]
    pub fn measured_roundtrip_field(&self) -> String {
        match self.measured_roundtrip_ms {
            Some(ms) if ms.is_finite() => format!("{ms:.4}"),
            _ => "none".to_owned(),
        }
    }

    /// 某个方向的标称时延（毫秒）。
    #[must_use]
    pub fn nominal_of(&self, direction: Direction) -> Option<f64> {
        self.nominals
            .iter()
            .find(|item| item.direction == direction)
            .map(|item| item.latency_ms)
    }

    /// 某个方向的回调统计。
    #[must_use]
    pub fn callback_of(&self, direction: Direction) -> Option<&CallbackReport> {
        self.callbacks
            .iter()
            .find(|item| item.direction == direction)
    }

    fn opt_ms(value: Option<f64>) -> String {
        match value {
            Some(ms) if ms.is_finite() => format!("{ms:.4}"),
            _ => "none".to_owned(),
        }
    }

    /// **机器可读行**（单行、键序固定、值里不含空白 ⇒ 可被 [`parse_bench_line`] 严格解析）。
    #[must_use]
    pub fn bench_line(&self) -> String {
        let input = self.nominal_of(Direction::Input);
        let output = self.nominal_of(Direction::Output);
        let sum = match (input, output) {
            (Some(a), Some(b)) => Self::opt_ms(Some(a + b)),
            _ => "none".to_owned(),
        };
        let jitter = |direction: Direction, pick: fn(&JitterStats) -> f64| -> String {
            match self.callback_of(direction).and_then(|item| item.stats) {
                Some(stats) => format!("{:.4}", pick(&stats)),
                None => "none".to_owned(),
            }
        };
        let driver = |direction: Direction, pick: fn(&MsDistribution) -> f64| -> String {
            match self
                .callback_of(direction)
                .and_then(|item| item.driver_latency)
            {
                None => "none".to_owned(),
                Some(distribution) if driver_latency_unreported(&distribution) => {
                    DRIVER_LATENCY_UNREPORTED.to_owned()
                }
                Some(distribution) => format!("{:.4}", pick(&distribution)),
            }
        };
        let driver_reported = |direction: Direction| -> String {
            match self
                .callback_of(direction)
                .and_then(|item| item.driver_latency)
            {
                None => "none".to_owned(),
                Some(distribution) => (!driver_latency_unreported(&distribution)).to_string(),
            }
        };
        let callbacks = |direction: Direction| -> String {
            match self.callback_of(direction) {
                Some(item) => item.callbacks.to_string(),
                None => "none".to_owned(),
            }
        };
        let errors = |direction: Direction| -> String {
            match self.callback_of(direction) {
                Some(item) => item.backend_errors.to_string(),
                None => "none".to_owned(),
            }
        };
        format!(
            "BENCH baseline={BASELINE_NUMBER} label={label} verdict={verdict} evidence={evidence} \
devices={devices} output_devices={outputs} input_devices={inputs} \
measured_roundtrip_ms={measured} target_ms={target:.4} \
nominal_out_ms={nominal_out} nominal_in_ms={nominal_in} nominal_io_sum_ms={nominal_sum} \
nominal_io_sum_is_roundtrip=false \
callbacks_out={callbacks_out} callbacks_in={callbacks_in} \
backend_errors_out={errors_out} backend_errors_in={errors_in} \
jitter_out_p50_ms={out_p50} jitter_out_p99_ms={out_p99} jitter_out_max_ms={out_max} \
jitter_in_p50_ms={in_p50} jitter_in_p99_ms={in_p99} jitter_in_max_ms={in_max} \
driver_out_latency_source={DRIVER_OUT_LATENCY_SOURCE} \
driver_out_latency_reported={driver_out_reported} \
driver_out_latency_p50_ms={driver_out_p50} driver_out_latency_p99_ms={driver_out_p99} \
driver_out_latency_max_ms={driver_out_max} \
driver_in_latency_source={DRIVER_IN_LATENCY_SOURCE} \
driver_in_latency_reported={driver_in_reported} \
driver_in_latency_p50_ms={driver_in_p50} driver_in_latency_p99_ms={driver_in_p99} \
driver_in_latency_max_ms={driver_in_max} \
driver_io_sum_is_roundtrip=false loopback={loopback}",
            label = sanitize_label(&self.label),
            verdict = self.verdict().as_str(),
            evidence = self.evidence.as_str(),
            devices = self.device_count(),
            outputs = self
                .devices
                .iter()
                .filter(|device| device.direction == Direction::Output)
                .count(),
            inputs = self
                .devices
                .iter()
                .filter(|device| device.direction == Direction::Input)
                .count(),
            measured = self.measured_roundtrip_field(),
            target = self.target_ms,
            nominal_out = Self::opt_ms(output),
            nominal_in = Self::opt_ms(input),
            nominal_sum = sum,
            callbacks_out = callbacks(Direction::Output),
            callbacks_in = callbacks(Direction::Input),
            errors_out = errors(Direction::Output),
            errors_in = errors(Direction::Input),
            out_p50 = jitter(Direction::Output, |stats| stats.p50_ms),
            out_p99 = jitter(Direction::Output, |stats| stats.p99_ms),
            out_max = jitter(Direction::Output, |stats| stats.max_ms),
            in_p50 = jitter(Direction::Input, |stats| stats.p50_ms),
            in_p99 = jitter(Direction::Input, |stats| stats.p99_ms),
            in_max = jitter(Direction::Input, |stats| stats.max_ms),
            driver_out_reported = driver_reported(Direction::Output),
            driver_out_p50 = driver(Direction::Output, |distribution| distribution.p50_ms),
            driver_out_p99 = driver(Direction::Output, |distribution| distribution.p99_ms),
            driver_out_max = driver(Direction::Output, |distribution| distribution.max_ms),
            driver_in_reported = driver_reported(Direction::Input),
            driver_in_p50 = driver(Direction::Input, |distribution| distribution.p50_ms),
            driver_in_p99 = driver(Direction::Input, |distribution| distribution.p99_ms),
            driver_in_max = driver(Direction::Input, |distribution| distribution.max_ms),
            loopback = self.evidence == Evidence::LoopbackMeasured,
        )
    }

    /// 人读的摘要：**先说什么被测了、什么没被测**，再给数字。
    #[must_use]
    pub fn human_summary(&self) -> String {
        let mut out = String::new();
        out.push_str(
            "MEASURES: nominal per-direction latency (device-reported buffer frames / sample rate); \
device-reported actual buffer frames after opening; host-reported driver-side latency \
(output playback-minus-callback, input callback-minus-capture) as p50/p99/max; callback arrival \
jitter (p50/p99/max) on this CPU; and - only with `--loopback` - a REAL output->input capture \
comparison: a linear chirp (200 Hz -> 8 kHz, ~50 ms) is played on the output stream and \
matched-filtered (normalized cross-correlation) over the input capture. That roundtrip is the \
difference between the two callbacks' own Instants (same process, same clock).\n",
        );
        out.push_str(
            "DOES-NOT-MEASURE: without `--loopback`, the acoustic / DAC-ADC roundtrip itself. The \
playback/capture instants are the HOST's own prediction (CoreAudio folds in \
kAudioDevicePropertyLatency + safety offset, WASAPI IAudioClient::GetStreamLatency, ALSA the PCM \
delay, PulseAudio an estimate) - they are not a measured loop. With `--loopback` the figure is \
still the HOST-OBSERVED callback-to-callback roundtrip: it starts when the output callback that \
carried the chirp was invoked (NOT when the samples left the DAC) and ends when the input callback \
that carried the chirp was invoked; it therefore includes the driver buffers and EXCLUDES the \
DAC/ADC analog sections. On a virtual loopback (BlackHole/Loopback) there is no AD/DA at all, so \
that number is a LOWER BOUND for a real hardware roundtrip - it is NOT equal to it.\n",
        );
        if self.device_count() > 0 && self.evidence == Evidence::NominalOnly {
            out.push_str(&format!("NO-LOOPBACK: {NO_LOOPBACK_REASON}\n"));
        }
        if self.device_count() == 0 {
            out.push_str(&format!("NO-DEVICE: {NO_DEVICE_REASON}\n"));
        }
        if self.evidence == Evidence::LoopbackMeasured {
            out.push_str(&format!(
                "LOOPBACK: measured_roundtrip_ms={ms} source=chirp-normalized-cross-correlation \
kind=host-observed-callback-to-callback-not-acoustic \
scope=includes-driver-buffers-excludes-DAC-ADC-analog \
note=virtual-loopback-is-a-LOWER-BOUND-not-a-real-hardware-roundtrip\n",
                ms = self.measured_roundtrip_field(),
            ));
        }
        for device in &self.devices {
            out.push_str(&format!(
                "DEVICE index={index} direction={direction} name=\"{name}\" driver={driver} \
interface={interface} channels={channels} sample_rate={rate} format={format} \
buffer_min={min} buffer_max={max} buffer_unknown={unknown} buffer_frames_reported={reported}\n",
                index = device.index,
                direction = device.direction.as_str(),
                name = device.name,
                driver = device.driver.as_deref().unwrap_or("unknown"),
                interface = device.interface.as_deref().unwrap_or("unknown"),
                channels = device
                    .default_channels
                    .map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
                rate = device
                    .default_sample_rate
                    .map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
                format = device.default_sample_format.as_deref().unwrap_or("unknown"),
                min = device
                    .buffer_min_frames
                    .map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
                max = device
                    .buffer_max_frames
                    .map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
                unknown = device.buffer_range_unknown,
                reported = device
                    .buffer_frames_reported
                    .map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
            ));
        }
        for nominal in &self.nominals {
            out.push_str(&format!(
                "NOMINAL direction={direction} buffer_frames={frames} sample_rate={rate} \
latency_ms={ms:.4} kind=nominal-not-roundtrip\n",
                direction = nominal.direction.as_str(),
                frames = nominal.buffer_frames,
                rate = nominal.sample_rate_hz,
                ms = nominal.latency_ms,
            ));
        }
        for callback in &self.callbacks {
            match callback.stats {
                Some(stats) => out.push_str(&format!(
                    "CALLBACK direction={direction} callbacks={callbacks} backend_errors={errors} \
nominal_period_ms={period:.4} jitter_p50_ms={p50:.4} jitter_p99_ms={p99:.4} \
jitter_max_ms={max:.4} jitter_mean_ms={mean:.4} kind=cpu-scheduling-not-roundtrip\n",
                    direction = callback.direction.as_str(),
                    callbacks = callback.callbacks,
                    errors = callback.backend_errors,
                    period = stats.nominal_period_ms,
                    p50 = stats.p50_ms,
                    p99 = stats.p99_ms,
                    max = stats.max_ms,
                    mean = stats.mean_ms,
                )),
                None => out.push_str(&format!(
                    "CALLBACK direction={direction} callbacks={callbacks} backend_errors={errors} \
jitter=unmeasured kind=cpu-scheduling-not-roundtrip\n",
                    direction = callback.direction.as_str(),
                    callbacks = callback.callbacks,
                    errors = callback.backend_errors,
                )),
            }
            match callback.driver_latency {
                Some(distribution) if driver_latency_unreported(&distribution) => {
                    out.push_str(&format!(
                        "DRIVER-LATENCY direction={direction} source={source} reported=false \
value={DRIVER_LATENCY_UNREPORTED} note=the-host-reported-playback-equals-callback-so-this-is-\
NOT-zero-latency\n",
                        direction = callback.direction.as_str(),
                        source = match callback.direction {
                            Direction::Input => DRIVER_IN_LATENCY_SOURCE,
                            Direction::Output => DRIVER_OUT_LATENCY_SOURCE,
                        },
                    ))
                }
                Some(distribution) => out.push_str(&format!(
                    "DRIVER-LATENCY direction={direction} source={source} reported=true \
samples={samples} p50_ms={p50:.4} p99_ms={p99:.4} max_ms={max:.4} mean_ms={mean:.4} \
kind=host-reported-driver-side-not-acoustic\n",
                    direction = callback.direction.as_str(),
                    source = match callback.direction {
                        Direction::Input => DRIVER_IN_LATENCY_SOURCE,
                        Direction::Output => DRIVER_OUT_LATENCY_SOURCE,
                    },
                    samples = distribution.samples,
                    p50 = distribution.p50_ms,
                    p99 = distribution.p99_ms,
                    max = distribution.max_ms,
                    mean = distribution.mean_ms,
                )),
                None => out.push_str(&format!(
                    "DRIVER-LATENCY direction={direction} source={source} reported=none \
value=none kind=host-reported-driver-side-not-acoustic\n",
                    direction = callback.direction.as_str(),
                    source = match callback.direction {
                        Direction::Input => DRIVER_IN_LATENCY_SOURCE,
                        Direction::Output => DRIVER_OUT_LATENCY_SOURCE,
                    },
                )),
            }
        }
        for note in &self.notes {
            out.push_str(&format!("NOTE: {note}\n"));
        }
        out
    }
}

/// 把标签规范成机器可读行能承受的形式：空白与 `=` 一律换成 `-`。
#[must_use]
pub fn sanitize_label(label: &str) -> String {
    if label.is_empty() {
        return "default".to_owned();
    }
    label
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':') {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

/// 解析 [`Report::bench_line`] 产出的机器可读行。
#[derive(Clone, Debug, PartialEq)]
pub struct BenchFields {
    /// `baseline=`（恒为 `005`，否则解析失败）。
    pub baseline: String,
    /// `label=`。
    pub label: String,
    /// `verdict=`。
    pub verdict: String,
    /// `evidence=`。
    pub evidence: String,
    /// `devices=`。
    pub devices: usize,
    /// `measured_roundtrip_ms=`；字面 `none` ⇒ `None`。
    pub measured_roundtrip_ms: Option<f64>,
    /// `target_ms=`。
    pub target_ms: f64,
    /// `nominal_out_ms=`；`none` ⇒ `None`。
    pub nominal_out_ms: Option<f64>,
    /// `nominal_in_ms=`；`none` ⇒ `None`。
    pub nominal_in_ms: Option<f64>,
    /// `nominal_io_sum_ms=`；`none` ⇒ `None`。
    pub nominal_io_sum_ms: Option<f64>,
    /// `nominal_io_sum_is_roundtrip=`。
    pub nominal_io_sum_is_roundtrip: bool,
    /// `loopback=`。
    pub loopback: bool,
    /// `jitter_out_p99_ms=`；`none` ⇒ `None`。
    pub jitter_out_p99_ms: Option<f64>,
    /// `jitter_in_p99_ms=`；`none` ⇒ `None`。
    pub jitter_in_p99_ms: Option<f64>,
    /// `driver_out_latency_p99_ms=`；`none` ⇒ `None`，
    pub driver_out_latency_p99_ms: Option<f64>,
    /// `driver_out_latency_reported=`；`none`（没采到）也记 `false`。
    pub driver_out_latency_reported: bool,
    /// `driver_in_latency_p99_ms=`；`none` ⇒ `None`。
    pub driver_in_latency_p99_ms: Option<f64>,
    /// `driver_in_latency_reported=`。
    pub driver_in_latency_reported: bool,
    /// `driver_io_sum_is_roundtrip=`（恒为 `false` —— 驱动侧**故意不给合计**）。
    pub driver_io_sum_is_roundtrip: bool,
}

/// 严格解析机器可读行：首 token 必须是 `BENCH`，其余每个 token 必须是 `key=value`，
#[must_use]
pub fn parse_bench_line(line: &str) -> Option<BenchFields> {
    let mut tokens = line.split_whitespace();
    if tokens.next()? != "BENCH" {
        return None;
    }
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    for token in tokens {
        let (key, value) = token.split_once('=')?;
        if key.is_empty() {
            return None;
        }
        pairs.push((key, value));
    }
    let baseline = lookup(&pairs, "baseline")?;
    if baseline != BASELINE_NUMBER {
        return None;
    }
    Some(BenchFields {
        baseline: baseline.to_owned(),
        label: lookup(&pairs, "label")?.to_owned(),
        verdict: lookup(&pairs, "verdict")?.to_owned(),
        evidence: lookup(&pairs, "evidence")?.to_owned(),
        devices: lookup(&pairs, "devices")?.parse::<usize>().ok()?,
        measured_roundtrip_ms: number_field(&pairs, "measured_roundtrip_ms")?,
        target_ms: lookup(&pairs, "target_ms")?.parse::<f64>().ok()?,
        nominal_out_ms: number_field(&pairs, "nominal_out_ms")?,
        nominal_in_ms: number_field(&pairs, "nominal_in_ms")?,
        nominal_io_sum_ms: number_field(&pairs, "nominal_io_sum_ms")?,
        nominal_io_sum_is_roundtrip: lookup(&pairs, "nominal_io_sum_is_roundtrip")? == "true",
        loopback: lookup(&pairs, "loopback")? == "true",
        jitter_out_p99_ms: number_field(&pairs, "jitter_out_p99_ms")?,
        jitter_in_p99_ms: number_field(&pairs, "jitter_in_p99_ms")?,
        driver_out_latency_p99_ms: driver_number_field(&pairs, "driver_out_latency_p99_ms")?,
        driver_out_latency_reported: lookup(&pairs, "driver_out_latency_reported")? == "true",
        driver_in_latency_p99_ms: driver_number_field(&pairs, "driver_in_latency_p99_ms")?,
        driver_in_latency_reported: lookup(&pairs, "driver_in_latency_reported")? == "true",
        driver_io_sum_is_roundtrip: lookup(&pairs, "driver_io_sum_is_roundtrip")? == "true",
    })
}

/// 在 `key=value` 序列里找 `key`（用显式生命周期，避免闭包返回借用时的推断陷阱）。
fn lookup<'a>(pairs: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, value)| *value)
}

/// 读一个"数值或字面 `none`"的字段。外层 `None` = **字段缺失**（坏行），
fn number_field(pairs: &[(&str, &str)], key: &str) -> Option<Option<f64>> {
    match lookup(pairs, key)? {
        "none" => Some(None),
        raw => Some(Some(raw.parse::<f64>().ok()?)),
    }
}

/// 读**驱动侧时延**字段：`none`（没采到）与 [`DRIVER_LATENCY_UNREPORTED`]（主机不报）
fn driver_number_field(pairs: &[(&str, &str)], key: &str) -> Option<Option<f64>> {
    match lookup(pairs, key)? {
        "none" => Some(None),
        DRIVER_LATENCY_UNREPORTED => Some(None),
        raw => Some(Some(raw.parse::<f64>().ok()?)),
    }
}

/// `--loopback` 腿的 chirp **起始频率**（Hz）。
pub const LOOPBACK_CHIRP_START_HZ: f64 = 200.0;

/// `--loopback` 腿的 chirp **终止频率**（Hz）。
pub const LOOPBACK_CHIRP_END_HZ: f64 = 8_000.0;

/// `--loopback` 腿的 chirp **时长**（毫秒）。
pub const LOOPBACK_CHIRP_MS: f64 = 50.0;

/// 判定"检出"的**峰值比**阈值 = `|互相关峰| / 主瓣外次高峰`（SNR 类读数）。
pub const LOOPBACK_PEAK_RATIO_THRESHOLD: f32 = 3.0;

/// 归一化互相关分母的下限（防 0/0）。**不是**阈值。
const NCC_EPS: f32 = 1e-12;

/// [`detect_delay_frames`] 的检出结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detected {
    /// 参考信号在 `recorded` 里的**起点**（帧）= 互相关峰所在的滞后 `d`。
    pub delay_frames: usize,
    /// 峰值处的**归一化互相关**（带符号；`±1` = 完全对齐）。
    pub peak_ncc: f32,
    /// **峰值比**（SNR 类读数）：`|峰| / 次高 |ncc|`。
    pub peak_ratio: f32,
    /// 扫过的滞后总数（`recorded.len() - reference.len() + 1`）。
    pub lags: usize,
}

/// 生成一条**线性 chirp**参考信号（单声道 `f32`）。
#[must_use]
pub fn loopback_chirp(sample_rate_hz: u32, chirp_ms: f64) -> Vec<f32> {
    /// 首尾淡入淡出各占 chirp 的比例。
    const FADE_FRACTION: f64 = 0.05;
    if sample_rate_hz == 0 || !chirp_ms.is_finite() || chirp_ms <= 0.0 {
        return Vec::new();
    }
    let length = (f64::from(sample_rate_hz) * chirp_ms / 1000.0).round() as usize;
    if length == 0 {
        return Vec::new();
    }
    let rate = f64::from(sample_rate_hz);
    let total = length as f64;
    let sweep = LOOPBACK_CHIRP_END_HZ - LOOPBACK_CHIRP_START_HZ;
    let fade = ((total * FADE_FRACTION).round() as usize).max(1);
    let mut samples = Vec::with_capacity(length);
    for index in 0..length {
        let t = index as f64 / rate;
        let phase = std::f64::consts::TAU
            * (LOOPBACK_CHIRP_START_HZ * t + sweep * t * t / (2.0 * total / rate));
        let mut value = libm::sin(phase) as f32;
        if index < fade {
            let ramp = 0.5 - 0.5 * libm::cos(std::f64::consts::PI * index as f64 / fade as f64);
            value *= ramp as f32;
        }
        if index + fade >= length {
            let tail = (length - 1 - index) as f64 / fade as f64;
            let ramp = 0.5 - 0.5 * libm::cos(std::f64::consts::PI * tail);
            value *= ramp as f32;
        }
        samples.push(value);
    }
    samples
}

/// **归一化互相关（matched filter）**：检出参考信号在录音里的滞后。
#[must_use]
pub fn detect_delay_frames(
    reference: &[f32],
    recorded: &[f32],
    threshold: f32,
) -> Option<Detected> {
    let length = reference.len();
    if length == 0 || recorded.len() < length {
        return None;
    }
    let reference_energy: f64 = reference
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    if reference_energy <= f64::from(NCC_EPS) {
        return None;
    }
    let reference_norm = reference_energy.sqrt();
    let lags = recorded.len() - length + 1;
    let mut ncc = vec![0.0f32; lags];
    for d in 0..lags {
        let mut dot = 0.0f64;
        let mut energy = 0.0f64;
        for i in 0..length {
            let x = f64::from(reference[i]);
            let y = f64::from(recorded[d + i]);
            dot += x * y;
            energy += y * y;
        }
        let denominator = reference_norm * energy.sqrt();
        ncc[d] = if denominator <= f64::from(NCC_EPS) {
            0.0
        } else {
            (dot / denominator) as f32
        };
    }
    let mut best = 0usize;
    let mut best_abs = 0.0f32;
    for (d, value) in ncc.iter().enumerate() {
        let magnitude = value.abs();
        if magnitude > best_abs {
            best_abs = magnitude;
            best = d;
        }
    }
    let guard = (length / 8).max(1);
    let mut second_abs = 0.0f32;
    for (d, value) in ncc.iter().enumerate() {
        if d.abs_diff(best) > guard {
            let magnitude = value.abs();
            if magnitude > second_abs {
                second_abs = magnitude;
            }
        }
    }
    let peak_ratio = if second_abs <= NCC_EPS {
        if best_abs <= NCC_EPS {
            0.0
        } else {
            f32::INFINITY
        }
    } else {
        best_abs / second_abs
    };
    if best_abs <= 0.0 || peak_ratio < threshold {
        return None;
    }
    Some(Detected {
        delay_frames: best,
        peak_ncc: ncc[best],
        peak_ratio,
        lags,
    })
}
