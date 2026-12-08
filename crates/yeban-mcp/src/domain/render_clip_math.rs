//! 音频片段装配的**零第三方依赖纯逻辑**：帧落位、增益合成、声道布局矩阵、
//! 重采样判定与容器魔数嗅探。编码器延迟/填充的裁剪区间**只**在
//! `yeban_decode::trim` 定义（生产调用 `DecodedAsset::encoder_trim_span`），
//! 这里不再保留第二份口径。
//!
//! ## 为什么单独一个模块
//!
//! 本 crate 一旦依赖 `yeban-render`（rayon/hound/midly）与 `yeban-decode`
//! （symphonia/rubato）就不能在本机编译（`AGENTS.md` §5.2 的本机纪律），
//! 而"片段落在哪一帧、增益怎么合成、声道怎么映射、要不要重采样"这几件事
//! 完全不依赖任何第三方 crate。把它们抽到这里，就能用
//!
//! ```text
//! rustc --edition 2024 --test -D warnings crates/yeban-mcp/verify/render_pure.rs
//! ```
//!
//! 在本机**真的执行**（`#[path]` 引入本文件的**真实源码**，不是抄一份会漂移的副本）。
//!
//! ## 这一层允许什么运算
//!
//! 只用 `+ - * /`、比较与整数运算，以及从 [`super::render_math`] 复用的
//! `ticks_to_frames`（它内部的 `f64::round` 是 IEEE 754 精确指定的
//! `roundToIntegralTiesAway`，不是超越函数）。`dB → 线性` 的 `libm::powf` 留在
//! [`super::render`]，因为超越函数的位模式预算属于 [ARCH-DET-001] 的另一类
//! （见 `ADR-0001` **D32**："重采样与超越函数按类别分策"）。
//!
//! ## 这一层**不**做什么（边界，别误读）
//!
//! - [`sniff_container`] 只按**魔数**给一个"看起来是什么容器"的**报告用**结论。
//!   它**不**是支持性裁决：真正的裁决永远是 `yeban-decode`（symphonia）能不能解出来。
//!   拿嗅探结果去拒绝一个解码器其实能解的流，等于用一个猜的答案换掉一个真的答案。
//! - 重采样本身不在这一层：这里只判"要不要"（[`needs_resample`]），
//!   真正做转换的是 `yeban_decode::resample_interleaved`（rubato sinc，
//!   口径见 `docs/ledger/decode-core-notes.md` §6 与 `ADR-0001` D26）。

use super::render_math::frames_at_tick;

/// 一个音频片段摆放的**时间轴帧区间** `[start, end)`。
///
/// 口径（与 MIDI 音符的 [`super::render_math::note_frame_span`] 一致）：
///
/// - 起点 = `ticks_to_frames(placement.start_tick)`（四舍五入到最近帧）；
/// - 终点 = `ticks_to_frames(placement.start_tick + max(duration_ticks, 1))`，
///   并且**至少比起点大 1 帧** —— 摆放的时值在模型层被校验为非零，
///   一个"非零时值却渲染出 0 帧"的片段是丢音，不是精确。
///
/// `placement.duration_ticks` 是**剪辑边界**（硬切，不做淡出）：素材比它长就截断，
/// 比它短就留静音尾巴。这个语义与 DAW 里"摆放长度 = 片段可见长度"一致。
#[must_use]
pub fn clip_frame_span(
    start_tick: u64,
    duration_ticks: u64,
    ppq: u64,
    bpm: f64,
    sample_rate: u32,
) -> (i64, i64) {
    clip_frame_span_with_tempo(
        start_tick,
        duration_ticks,
        ppq,
        &yeban_model::time_math::TempoMap::constant(bpm),
        sample_rate,
    )
}

/// 同 [`clip_frame_span`]，但 tick → 帧读 `tempo`（空表与本函数逐位相同；
/// 非空走模型层的分段常速换算，`#339`，[ADR-0021]）。
#[must_use]
pub fn clip_frame_span_with_tempo(
    start_tick: u64,
    duration_ticks: u64,
    ppq: u64,
    tempo: &yeban_model::time_math::TempoMap,
    sample_rate: u32,
) -> (i64, i64) {
    let start = saturating_i64(frames_at_tick(start_tick, ppq, tempo, sample_rate));
    let end_tick = start_tick.saturating_add(duration_ticks.max(1));
    let end = saturating_i64(frames_at_tick(end_tick, ppq, tempo, sample_rate));
    (start, end.max(start.saturating_add(1)))
}

/// `u64` → `i64` 的饱和转换（帧数上限远小于 `i64::MAX`，这里是防御性写法）。
#[must_use]
fn saturating_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// 一条音轨上的音频片段在**合成之后**的增益（dB）。
///
/// 两级增益都是 dB，因此"先求和再转线性"与"分别转线性再相乘"在数学上等价，
/// 但只有前者是**一次**超越函数求值 —— 后者会引入两次舍入，
/// 而 [ARCH-DET-001] 的 L1 判据比较的是位模式。
///
/// 返回 `None` 表示**静音**（不可闻：`mute` / 未 `solo`），调用方据此把增益取 0，
/// 而不是把"静音"表示成一个极小的 dB。
///
/// 非有限的 dB 值按"未上报"处理（取 0 dB），与
/// [`yeban_render::render::db_to_linear`] 对非有限输入返回 `1.0` 的口径一致 ——
/// 两处对同一个病态输入给出同一个答案，不会产生"一个说静音、一个说满增益"的分歧。
#[must_use]
pub fn combined_gain_db(clip_gain_db: f32, track_volume_db: f32, audible: bool) -> Option<f32> {
    if !audible {
        return None;
    }
    let clip = if clip_gain_db.is_finite() {
        clip_gain_db
    } else {
        0.0
    };
    let track = if track_volume_db.is_finite() {
        track_volume_db
    } else {
        0.0
    };
    Some(clip + track)
}

/// 素材声道数 → 母线声道数的映射方式。
///
/// 素材声道数 → 母线声道数的映射方式及判定函数（重导出 `yeban_render::clip_source` 唯一实现）。
pub use yeban_render::clip_source::{ChannelLayout, channel_layout};

/// 素材采样率是否必须转换才能进这条渲染管线。
///
/// `true` 时调用方**必须**走 `yeban_decode::resample_interleaved`
/// （rubato sinc，[ARCH-DSP-002] / D26），**不得**用"改个采样率标签"或
/// "丢帧"代替 —— 前者是改时长、后者是改音高，两者都是静默的错误音频。
#[must_use]
pub const fn needs_resample(asset_rate: u32, target_rate: u32) -> bool {
    asset_rate != target_rate
}

/// 容器形态的**魔数**分类（报告用，不是裁决）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerSniff {
    /// `RIFF....WAVE`。
    RiffWave,
    /// `fLaC`。
    Flac,
    /// `OggS`。
    Ogg,
    /// 魔数不认识（可能是别的容器，也可能就是坏字节）。
    Unknown,
}

impl ContainerSniff {
    /// 进响应的规范名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::RiffWave => "RIFF/WAVE",
            Self::Flac => "FLAC",
            Self::Ogg => "Ogg",
            Self::Unknown => "unknown",
        }
    }
}

/// 按魔数嗅探容器。**只用于报告**（见模块文档的边界一节）。
#[must_use]
pub fn sniff_container(bytes: &[u8]) -> ContainerSniff {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return ContainerSniff::RiffWave;
    }
    if bytes.starts_with(b"fLaC") {
        return ContainerSniff::Flac;
    }
    if bytes.starts_with(b"OggS") {
        return ContainerSniff::Ogg;
    }
    ContainerSniff::Unknown
}

/// `yeban-decode` 启用的容器/编解码矩阵（响应与台账**共用同一份字符串**）。
pub const SUPPORTED_ASSET_SUMMARY: &str =
    "WAV (PCM 8/16/24/32-bit 与 f32, 含 ADPCM) / FLAC / Ogg-Vorbis; 1-2 声道";
/// 明确**不**支持的容器/编解码（feature 未启用，遇到即 RENDER_FAILED）。
pub const UNSUPPORTED_ASSET_SUMMARY: &str =
    "Matroska / AIFF / CAF / ISO-MP4 / MP3 / AAC / ALAC (feature 未启用); 声道数 > 2";
/// 重采样口径（D26）的一句话说明。
pub const RESAMPLER_SUMMARY: &str = "rubato Async::<f32>::new_sinc, 窗 BlackmanHarris2, sinc_len=256, chunk=1024, \
     max_relative_ratio=1.0, 前置延迟已被上游 process_all_into_buffer 裁掉";
