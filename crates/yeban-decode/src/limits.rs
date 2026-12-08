//! 解码预算与长度算术 —— **零第三方依赖**的纯逻辑层。

use std::error::Error;
use std::fmt;

/// 默认预算的第一档参考采样率：96 kHz（`HD-24` 点名的最坏采样率）。
pub const DEFAULT_REFERENCE_RATE: u32 = 96_000;

/// 默认预算的第一档参考声道数：2（立体声整场工程）。
pub const DEFAULT_REFERENCE_CHANNELS: u16 = 2;

/// 默认预算的第一档时长要求：3 小时（一次整场录音/工程）。
pub const DEFAULT_REFERENCE_SECONDS: u64 = 3 * 60 * 60;

/// 默认预算的第二档参考声道数：8（多声道母带/现场分轨）。
pub const DEFAULT_MULTITRACK_CHANNELS: u16 = 8;

/// 默认预算的第二档时长要求：30 分钟。
pub const DEFAULT_MULTITRACK_SECONDS: u64 = 30 * 60;

/// 时长闸门的默认值：6 小时。
pub const DEFAULT_MAX_DURATION_SECS: u64 = 6 * 60 * 60;

/// 容器开销余量：1 MiB。
pub const CONTAINER_OVERHEAD_BYTES: u64 = 1024 * 1024;

/// 默认声道数闸门：64。
pub const DEFAULT_MAX_CHANNELS: u16 = 64;

/// 默认采样率闸门：768 kHz（DXD 级别之上再留一倍余量）。
pub const DEFAULT_MAX_SAMPLE_RATE: u32 = 768_000;

/// 默认重采样**比例**闸门：`1_000`（单位是"输出率 / 输入率"的倍数）。
pub const DEFAULT_MAX_RESAMPLE_RATIO: u64 = 1_000;

/// `seconds` 秒 × `channels` 声道交织 `f32` PCM 的精确字节数。
#[must_use]
pub const fn pcm_bytes_for(seconds: u64, sample_rate: u32, channels: u16) -> Option<u64> {
    if seconds == 0 || sample_rate == 0 || channels == 0 {
        return None;
    }
    let frames = seconds as u128 * sample_rate as u128;
    let samples = frames * channels as u128;
    let bytes = samples * 4; // 交织 f32，每个样本 4 字节
    if bytes > u64::MAX as u128 {
        return None;
    }
    Some(bytes as u64)
}

/// 单会话解码时长上限：10 分钟。48 kHz 立体声 10 分钟的驻留约
pub const ARA_SESSION_MAX_SECONDS: u64 = 10 * 60;

/// 单会话交织 f32 PCM 字节上限：256 MiB。48 kHz 立体声 10 分钟
pub const ARA_SESSION_MAX_PCM_BYTES: u64 = 256 * 1024 * 1024;

/// 单会话输入容器上限（解码前的磁盘文件长度）。
pub const ARA_SESSION_MAX_INPUT_BYTES: u64 = ARA_SESSION_MAX_PCM_BYTES + CONTAINER_OVERHEAD_BYTES;

/// 全部 ARA 会话的驻留内存总上限：2 GiB。64 个 1 小时会话在旧口径下
pub const ARA_TOTAL_SESSION_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// 驻留放大系数：16-bit 立体声 wav 的磁盘字节 → 解码后两份 f32
pub const ARA_RESIDENCY_FACTOR: u64 = 4;

/// ARA 解码预算（与全局默认预算脱钩，⛔ 不再吃 96 kHz 立体声 3 小时）。
#[must_use]
pub const fn ara_decode_budget() -> PcmBudget {
    PcmBudget::new(
        ARA_SESSION_MAX_INPUT_BYTES,
        ARA_SESSION_MAX_PCM_BYTES,
        8,
        96_000,
        ARA_SESSION_MAX_SECONDS,
        DEFAULT_MAX_RESAMPLE_RATIO,
    )
}

/// 解码分配之前的预算先行检查（GUI 与 MCP 同一口径）。
pub fn ara_preflight(file_bytes: u64, active_bytes: u64) -> Result<u64, String> {
    if file_bytes > ARA_SESSION_MAX_INPUT_BYTES {
        return Err(format!(
            "ARA 音频 {file_bytes} 字节超过单会话上限 {ARA_SESSION_MAX_INPUT_BYTES} 字节（{} 秒 / {} MiB PCM），拒绝解码",
            ARA_SESSION_MAX_SECONDS,
            ARA_SESSION_MAX_PCM_BYTES / (1024 * 1024)
        ));
    }
    let estimate = file_bytes.saturating_mul(ARA_RESIDENCY_FACTOR);
    let total = active_bytes.saturating_add(estimate);
    if total > ARA_TOTAL_SESSION_BYTES {
        return Err(format!(
            "ARA 会话总驻留 {total} 字节超过上限 {ARA_TOTAL_SESSION_BYTES} 字节（本次估计 {estimate} + 已有 {active_bytes}），拒绝解码"
        ));
    }
    Ok(estimate)
}

/// 一次解码的资源预算（**安全闸门**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmBudget {
    /// 单个输入容器（磁盘文件/内存切片）的字节上限。
    pub max_input_bytes: u64,
    /// 解码后**交织 f32 PCM** 的字节上限。
    pub max_pcm_bytes: u64,
    /// 声道数上限。
    pub max_channels: u16,
    /// 采样率上限 (Hz)。
    pub max_sample_rate: u32,
    /// 单次解码允许的音频时长上限（秒）。与声道数无关，因此能独立约束"低采样率 ×
    pub max_duration_secs: u64,
    /// 重采样**比例**上限（输出率 / 输入率，闭区间）。唯一判定点是
    pub max_resample_ratio: u64,
}

impl PcmBudget {
    /// 逐字段构造。
    #[must_use]
    pub const fn new(
        max_input_bytes: u64,
        max_pcm_bytes: u64,
        max_channels: u16,
        max_sample_rate: u32,
        max_duration_secs: u64,
        max_resample_ratio: u64,
    ) -> Self {
        Self {
            max_input_bytes,
            max_pcm_bytes,
            max_channels,
            max_sample_rate,
            max_duration_secs,
            max_resample_ratio,
        }
    }

    /// 交织 `f32` 样本总数上限（由 [`PcmBudget::max_pcm_bytes`] 换算）。
    #[must_use]
    pub const fn interleaved_samples_limit(&self) -> u64 {
        self.max_pcm_bytes / 4
    }

    /// 时长闸门在 `sample_rate` Hz 下的**帧数上界**：`max_duration_secs × sample_rate`。
    #[must_use]
    pub const fn max_duration_frames(&self, sample_rate: u32) -> u64 {
        let max_frames = self.max_duration_secs as u128 * sample_rate as u128;
        if max_frames > u64::MAX as u128 {
            u64::MAX
        } else {
            max_frames as u64
        }
    }

    /// 由**产品要求**反推一个预算：至少容纳 `seconds` 秒的 `sample_rate` Hz
    #[must_use]
    pub fn for_layout(seconds: u64, sample_rate: u32, channels: u16) -> Option<Self> {
        let pcm_bytes = pcm_bytes_for(seconds, sample_rate, channels)?;
        Some(Self {
            max_input_bytes: pcm_bytes.saturating_add(CONTAINER_OVERHEAD_BYTES),
            max_pcm_bytes: pcm_bytes,
            max_channels: channels,
            max_sample_rate: sample_rate,
            max_duration_secs: seconds,
            max_resample_ratio: DEFAULT_MAX_RESAMPLE_RATIO,
        })
    }
}

impl Default for PcmBudget {
    /// 由两条产品要求推导的默认预算（见模块文档）：
    fn default() -> Self {
        let reference = pcm_bytes_for(
            DEFAULT_REFERENCE_SECONDS,
            DEFAULT_REFERENCE_RATE,
            DEFAULT_REFERENCE_CHANNELS,
        )
        .expect("3 h @ 96 kHz stereo must fit in u64 bytes");
        let multitrack = pcm_bytes_for(
            DEFAULT_MULTITRACK_SECONDS,
            DEFAULT_REFERENCE_RATE,
            DEFAULT_MULTITRACK_CHANNELS,
        )
        .expect("30 min @ 96 kHz 8 ch must fit in u64 bytes");
        let pcm_bytes = if reference > multitrack {
            reference
        } else {
            multitrack
        };
        Self {
            max_input_bytes: pcm_bytes.saturating_add(CONTAINER_OVERHEAD_BYTES),
            max_pcm_bytes: pcm_bytes,
            max_channels: DEFAULT_MAX_CHANNELS,
            max_sample_rate: DEFAULT_MAX_SAMPLE_RATE,
            max_duration_secs: DEFAULT_MAX_DURATION_SECS,
            max_resample_ratio: DEFAULT_MAX_RESAMPLE_RATIO,
        }
    }
}

/// 重采样所用的 sinc 滤波器长度（抽头数）。
pub const SINC_LEN: u64 = 256;

/// 长度契约的相对容差：百万分之 1 000，也就是 0.1%。
pub const LEN_TOLERANCE_PPM: u64 = 1_000;

/// 长度契约的绝对容差下限（帧）。防止"短片段 + 相对容差"退化成零容差。
pub const MIN_LEN_TOLERANCE_FRAMES: u64 = 8;

/// "短片段"阈值（帧）：理想输出帧数低于此值时，重采样器被裁掉的前置延迟
pub const SHORT_CLIP_THRESHOLD_FRAMES: u64 = 4_096;

/// 声明的帧数与解出的帧数的**基线**容差：**0 帧**。
pub const DURATION_TOLERANCE_FRAMES: u64 = 0;

/// 解码循环里允许的"连续不推进"包数上限。
pub const MAX_IDLE_PACKETS: u32 = 1_024;

/// "解码不推进"计数器。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IdleGuard {
    idle: u32,
}

impl IdleGuard {
    /// 全新的计数器（0 次不推进）。
    #[must_use]
    pub const fn new() -> Self {
        Self { idle: 0 }
    }

    /// 记一次"这一轮没有产出样本"，返回 `true` 表示**已经超过** [`MAX_IDLE_PACKETS`]。
    #[must_use]
    pub fn bump(&mut self) -> bool {
        self.idle = self.idle.saturating_add(1);
        self.idle > MAX_IDLE_PACKETS
    }

    /// 归零（这一轮真的产出了样本）。
    pub fn reset(&mut self) {
        self.idle = 0;
    }

    /// 当前连续不推进的包数。
    #[must_use]
    pub fn idle(self) -> u32 {
        self.idle
    }
}

/// 预算/尺寸违规。全部是"输入不可信"导致的，一律返回而非 panic。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitViolation {
    /// 输入字节数超过上限。
    InputTooLarge {
        /// 实际（或声明）的字节数。
        bytes: u64,
        /// 生效的上限。
        limit: u64,
    },
    /// 声道数为 0。
    ZeroChannels,
    /// 声道数超过上限。
    TooManyChannels {
        /// 声明的声道数。
        channels: u16,
        /// 生效的上限。
        limit: u16,
    },
    /// 采样率为 0。
    ZeroSampleRate,
    /// 采样率超过上限。
    SampleRateTooHigh {
        /// 声明的采样率。
        rate: u32,
        /// 生效的上限。
        limit: u32,
    },
    /// 时长超过预算（**与字节无关**的独立闸门）。
    DurationTooLong {
        /// 帧数。
        frames: u64,
        /// 采样率。
        sample_rate: u32,
        /// `frames / sample_rate`（整秒，仅用于报错文案）。
        seconds: u64,
        /// 生效的时长上限（秒）。
        limit_secs: u64,
    },
    /// 交织样本总数超过 PCM 字节预算（`samples × 4 > max_pcm_bytes`）。
    PcmBudgetExceeded {
        /// 帧数。
        frames: u64,
        /// 声道数。
        channels: u16,
        /// `frames × channels` 的交织样本数。
        samples: u64,
        /// 生效的样本数上限（`max_pcm_bytes / 4`）。
        limit_samples: u64,
    },
    /// `frames × channels` 在 `u64` 里溢出。
    LayoutOverflow {
        /// 帧数。
        frames: u64,
        /// 声道数。
        channels: u16,
    },
    /// 重采样**比例**超过上限（`out_rate > in_rate × limit`）。
    ResampleRatioTooHigh {
        /// 输入采样率。
        in_rate: u32,
        /// 输出采样率。
        out_rate: u32,
        /// 生效的比例上限（输出率 / 输入率的倍数）。
        limit: u64,
    },
    /// 向分配器申请缓冲被拒绝（`Vec::try_reserve` 失败）。
    AllocationRefused {
        /// 本次想要追加的样本数。
        samples: u64,
    },
}

impl fmt::Display for LimitViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge { bytes, limit } => {
                write!(f, "input is {bytes} bytes, over the {limit}-byte cap")
            }
            Self::ZeroChannels => f.write_str("stream declares zero channels"),
            Self::TooManyChannels { channels, limit } => {
                write!(
                    f,
                    "stream declares {channels} channels, over the {limit} cap"
                )
            }
            Self::ZeroSampleRate => f.write_str("stream declares a zero sample rate"),
            Self::SampleRateTooHigh { rate, limit } => {
                write!(f, "stream declares {rate} Hz, over the {limit} Hz cap")
            }
            Self::DurationTooLong {
                frames,
                sample_rate,
                seconds,
                limit_secs,
            } => write!(
                f,
                "{frames} frames at {sample_rate} Hz is {seconds} s of audio, \
                 over the {limit_secs}-second duration cap"
            ),
            Self::PcmBudgetExceeded {
                frames,
                channels,
                samples,
                limit_samples,
            } => write!(
                f,
                "{frames} frames x {channels} channels = {samples} interleaved samples \
                 ({} bytes of f32 PCM), over the {limit_samples}-sample / {}-byte PCM budget",
                samples.saturating_mul(4),
                limit_samples.saturating_mul(4)
            ),
            Self::LayoutOverflow { frames, channels } => write!(
                f,
                "frame/channel product overflows: {frames} frames x {channels} channels"
            ),
            Self::ResampleRatioTooHigh {
                in_rate,
                out_rate,
                limit,
            } => write!(
                f,
                "resampling {in_rate} Hz to {out_rate} Hz is over the {limit}x \
                 output/input sample-rate ratio cap"
            ),
            Self::AllocationRefused { samples } => {
                write!(f, "allocator refused a buffer for {samples} more samples")
            }
        }
    }
}

impl Error for LimitViolation {}

/// 重采样长度契约：解出的输出帧数必须落在 `[min, max]` 闭区间内。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LenContract {
    /// 允许的最小输出帧数。
    pub min: u64,
    /// 允许的最大输出帧数。
    pub max: u64,
    /// `⌊输入帧数 × 输出率 / 输入率⌋`。
    pub ideal_floor: u64,
    /// `⌈输入帧数 × 输出率 / 输入率⌉`。
    pub ideal_ceil: u64,
}

/// 长度契约违约。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LenContractViolation {
    /// 采样率为 0，比例无定义。
    UndefinedRatio {
        /// 输入采样率。
        in_rate: u32,
        /// 输出采样率。
        out_rate: u32,
    },
    /// 采样率都非 0，但理想输出帧数连 `u64` 都放不下 ⇒ 契约无表示。
    Unrepresentable {
        /// 输入帧数。
        input_frames: u64,
        /// 输入采样率。
        in_rate: u32,
        /// 输出采样率。
        out_rate: u32,
    },
    /// 实际输出帧数落在契约区间之外。
    OutsideBounds {
        /// 实际输出帧数。
        produced: u64,
        /// 生效的契约。
        contract: LenContract,
    },
}

impl fmt::Display for LenContractViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UndefinedRatio { in_rate, out_rate } => {
                write!(f, "resample ratio undefined: {in_rate} Hz -> {out_rate} Hz")
            }
            Self::Unrepresentable {
                input_frames,
                in_rate,
                out_rate,
            } => write!(
                f,
                "resample length contract for {input_frames} frames ({in_rate} Hz -> \
                 {out_rate} Hz) does not fit in u64 frames"
            ),
            Self::OutsideBounds { produced, contract } => write!(
                f,
                "resampler produced {produced} frames, outside the contract {}..={} \
                 (ideal {}..={})",
                contract.min, contract.max, contract.ideal_floor, contract.ideal_ceil
            ),
        }
    }
}

impl Error for LenContractViolation {}

/// 校验输入字节数是否在预算内。
pub fn check_input_len(bytes: u64, budget: &PcmBudget) -> Result<(), LimitViolation> {
    if bytes > budget.max_input_bytes {
        return Err(LimitViolation::InputTooLarge {
            bytes,
            limit: budget.max_input_bytes,
        });
    }
    Ok(())
}

/// 精确计算 `frames × channels`；`u64` 放不下时返回错误，**绝不回绕**。
pub fn interleaved_samples(frames: u64, channels: u16) -> Result<u64, LimitViolation> {
    frames
        .checked_mul(u64::from(channels))
        .ok_or(LimitViolation::LayoutOverflow { frames, channels })
}

/// 校验一次解码的布局是否在预算内。
pub fn check_layout(
    channels: u16,
    sample_rate: u32,
    frames: u64,
    budget: &PcmBudget,
) -> Result<(), LimitViolation> {
    if channels == 0 {
        return Err(LimitViolation::ZeroChannels);
    }
    if channels > budget.max_channels {
        return Err(LimitViolation::TooManyChannels {
            channels,
            limit: budget.max_channels,
        });
    }
    if sample_rate == 0 {
        return Err(LimitViolation::ZeroSampleRate);
    }
    if sample_rate > budget.max_sample_rate {
        return Err(LimitViolation::SampleRateTooHigh {
            rate: sample_rate,
            limit: budget.max_sample_rate,
        });
    }
    let max_frames = budget.max_duration_frames(sample_rate);
    if frames > max_frames {
        return Err(LimitViolation::DurationTooLong {
            frames,
            sample_rate,
            seconds: frames / u64::from(sample_rate),
            limit_secs: budget.max_duration_secs,
        });
    }
    let samples = interleaved_samples(frames, channels)?;
    let limit_samples = budget.interleaved_samples_limit();
    if samples > limit_samples {
        return Err(LimitViolation::PcmBudgetExceeded {
            frames,
            channels,
            samples,
            limit_samples,
        });
    }
    Ok(())
}

/// 校验重采样**比例**（`out_rate / in_rate`）不超过 [`PcmBudget::max_resample_ratio`]。
pub fn check_resample_ratio(
    in_rate: u32,
    out_rate: u32,
    budget: &PcmBudget,
) -> Result<(), LimitViolation> {
    if in_rate == 0 || out_rate == 0 {
        return Err(LimitViolation::ZeroSampleRate);
    }
    if u128::from(out_rate) > u128::from(in_rate) * u128::from(budget.max_resample_ratio) {
        return Err(LimitViolation::ResampleRatioTooHigh {
            in_rate,
            out_rate,
            limit: budget.max_resample_ratio,
        });
    }
    Ok(())
}

/// 计算重采样的长度契约（精确有理数运算，零浮点）。
#[must_use]
pub fn resample_len_contract(
    input_frames: u64,
    out_rate: u32,
    in_rate: u32,
) -> Option<LenContract> {
    if in_rate == 0 || out_rate == 0 {
        return None;
    }
    if input_frames == 0 {
        return Some(LenContract {
            min: 0,
            max: 0,
            ideal_floor: 0,
            ideal_ceil: 0,
        });
    }
    let num = u128::from(out_rate);
    let den = u128::from(in_rate);
    let ideal = u128::from(input_frames) * num;
    let floor = ideal / den;
    let ceil = ideal.div_ceil(den);
    let relative = floor * u128::from(LEN_TOLERANCE_PPM) / 1_000_000;
    let mut slack = relative.max(u128::from(MIN_LEN_TOLERANCE_FRAMES));
    if floor < u128::from(SHORT_CLIP_THRESHOLD_FRAMES) {
        slack += u128::from(SINC_LEN);
    }
    Some(LenContract {
        min: u64::try_from(floor.saturating_sub(slack)).ok()?,
        max: u64::try_from(ceil + slack).ok()?,
        ideal_floor: u64::try_from(floor).ok()?,
        ideal_ceil: u64::try_from(ceil).ok()?,
    })
}

/// 校验重采样实际输出的帧数是否满足长度契约。
pub fn check_resampled_len(
    input_frames: u64,
    out_rate: u32,
    in_rate: u32,
    produced: u64,
) -> Result<LenContract, LenContractViolation> {
    if in_rate == 0 || out_rate == 0 {
        return Err(LenContractViolation::UndefinedRatio { in_rate, out_rate });
    }
    let contract = resample_len_contract(input_frames, out_rate, in_rate).ok_or(
        LenContractViolation::Unrepresentable {
            input_frames,
            in_rate,
            out_rate,
        },
    )?;
    if produced < contract.min || produced > contract.max {
        return Err(LenContractViolation::OutsideBounds { produced, contract });
    }
    Ok(contract)
}
