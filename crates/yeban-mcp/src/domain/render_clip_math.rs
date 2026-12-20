//! 音频片段装配的**零第三方依赖纯逻辑**：帧落位、增益合成、声道布局矩阵、

use super::render_math::frames_at_tick;

/// 一个音频片段摆放的**时间轴帧区间** `[start, end)`。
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
pub use yeban_render::clip_source::{ChannelLayout, channel_layout};

/// 素材采样率是否必须转换才能进这条渲染管线。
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
    /// ID3v2 或 MPEG 音频帧同步头。
    Mp3,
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
            Self::Mp3 => "MP3",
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
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
    {
        return ContainerSniff::Mp3;
    }
    ContainerSniff::Unknown
}

/// `yeban-decode` 启用的容器/编解码矩阵（响应与台账**共用同一份字符串**）。
pub const SUPPORTED_ASSET_SUMMARY: &str =
    "WAV (PCM 8/16/24/32-bit 与 f32, 含 ADPCM) / FLAC / Ogg-Vorbis / MP3; 1-2 声道";
/// 明确**不**支持的容器/编解码（feature 未启用，遇到即 RENDER_FAILED）。
pub const UNSUPPORTED_ASSET_SUMMARY: &str =
    "Matroska / CAF / ISO-MP4 / AAC / ALAC (feature 未启用); 声道数 > 2";
/// 重采样口径（D26）的一句话说明。
pub const RESAMPLER_SUMMARY: &str = "rubato Async::<f32>::new_sinc, 窗 BlackmanHarris2, sinc_len=256, chunk=1024, \
     max_relative_ratio=1.0, 前置延迟已被上游 process_all_into_buffer 裁掉";
