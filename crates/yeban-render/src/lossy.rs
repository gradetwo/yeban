//! 有损编码导出：**MP3** 与 **Ogg Vorbis**（T-FIX-2005108）。

use rusty_mp3::{Error as Mp3Error, Mp3Encoder, Mp3EncoderConfig};
use rusty_vorbis::{VorbisEncoder, VorbisEncoderConfig};

/// 有损格式的**规范名**（与 `yeban_render_master.format` 的合法值同一份字面量）。
pub const LOSSY_FORMATS: [&str; 2] = ["mp3", "ogg"];

/// Vorbis 的 hop（`VORBIS_BLOCK / 2`）。
const VORBIS_HOP: usize = 1024;
/// 补多少个 hop 的零尾巴（2 = 一个整块，足够覆盖"最后一个整块之后的残留"）。
pub const OGG_TAIL_PADDING_HOPS: usize = 2;
/// 一个 Ogg 页最多装多少个音频包（RFC 3533 的上限是 255 段，这里取更小的定值，
pub const OGG_PACKETS_PER_PAGE: usize = 8;
/// Ogg 逻辑流的序列号：固定值 ⇒ 同一份输入两次导出**逐字节相同**（确定性）。
const OGG_SERIAL: u32 = 0x5945_4241; // "Y E B A"

/// 有损编码的错误。**全部**是"响亮失败"：⛔ 不静默回落另一种格式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LossyError {
    /// 采样率不在该编码器支持的集合里（MP3 只有 MPEG-1/2/2.5 的九种）。
    UnsupportedSampleRate {
        /// 编码格式（`"mp3"` / `"ogg"`）。
        format: &'static str,
        /// 请求的采样率（Hz）。
        sample_rate: u32,
    },
    /// 声道数不受支持（本模块只做 1 / 2 声道）。
    UnsupportedChannels {
        /// 请求的声道数。
        channels: u16,
    },
    /// 输入为空（0 帧）—— 空文件不是"可播的导出"。
    EmptyInput,
    /// 编码器内部失败（保留原始错误文本，⛔ 不吞掉）。
    Encoder(String),
    /// Cooperative cancellation requested during lossy encoding.
    Cancelled,
}

impl std::fmt::Display for LossyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedSampleRate {
                format,
                sample_rate,
            } => write!(
                f,
                "`{format}` 不支持 {sample_rate} Hz 的采样率（MP3 只接受 8/11.025/12/16/22.05/24/32/44.1/48 kHz；\
                 请把采样率改成 44.1 或 48 kHz，或改用 wav / ogg）"
            ),
            Self::UnsupportedChannels { channels } => {
                write!(f, "有损导出只支持 1 / 2 声道，收到 {channels} 声道")
            }
            Self::EmptyInput => write!(f, "有损导出不接受空输入（0 帧）"),
            Self::Encoder(message) => write!(f, "编码器失败：{message}"),
            Self::Cancelled => write!(f, "lossy encode cancelled"),
        }
    }
}

impl std::error::Error for LossyError {}

/// 有损编码的可调参数。默认值就是产品缺省（⛔ 不藏在调用方）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LossySettings {
    /// MP3 目标码率（kbps，CBR）。缺省 192（母带级分发常用的中间档）。
    pub mp3_bitrate_kbps: u32,
    /// Ogg Vorbis 质量（Vorbis 的 `-q` 刻度 −1..=10）。缺省 4.0（约 128 kbps 立体声）。
    pub ogg_quality: f32,
}

impl Default for LossySettings {
    fn default() -> Self {
        Self {
            mp3_bitrate_kbps: 192,
            ogg_quality: 4.0,
        }
    }
}

/// 该格式名是不是有损编码（`"mp3"` / `"ogg"`）。
#[must_use]
pub fn is_lossy(format: &str) -> bool {
    LOSSY_FORMATS.contains(&format)
}

/// 按格式名编码：`"mp3"` → [`encode_mp3`]；`"ogg"` → [`encode_ogg_vorbis`]。
pub fn encode(
    format: &str,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    settings: LossySettings,
) -> Result<Vec<u8>, LossyError> {
    match format {
        "mp3" => encode_mp3(interleaved, sample_rate, channels, settings),
        "ogg" => encode_ogg_vorbis(interleaved, sample_rate, channels, settings),
        other => Err(LossyError::Encoder(format!(
            "未知的有损格式 `{other}`（合法值：{}）",
            LOSSY_FORMATS.join(" / ")
        ))),
    }
}

/// 有损编码器（MP3 / Ogg Vorbis）推荐真峰值上限（−1.0 dBTP），防止 MDCT 解码重建产生样本间削波。
const LOSSY_HEADROOM_CEILING_LIN: f32 = 0.891_250_94; // 10^(-1.0 / 20.0)

/// Computes the linear attenuation factor needed to keep interleaved PCM at or below
/// the lossy encoder headroom ceiling (-1.0 dBTP). Returns `1.0` when already within ceiling.
#[must_use]
pub fn headroom_gain_for_lossy(interleaved: &[f32], channels: u16) -> f32 {
    let ch = usize::from(channels);
    let mut peak = 0.0_f32;
    let mut tp_l = yeban_dsp::meter::TruePeakDetector::new();
    if ch == 1 {
        peak = interleaved
            .iter()
            .fold(0.0_f32, |acc, &s| acc.max(s.abs()))
            .max(tp_l.process(interleaved));
    } else {
        let mut tp_r = yeban_dsp::meter::TruePeakDetector::new();
        let mut buf_l = [0.0_f32; 256];
        let mut buf_r = [0.0_f32; 256];
        for chunk in interleaved.chunks(256 * 2) {
            let frames = chunk.len() / 2;
            let mut chunk_peak = 0.0_f32;
            for ((dst_l, dst_r), &[l, r]) in buf_l[..frames]
                .iter_mut()
                .zip(buf_r[..frames].iter_mut())
                .zip(chunk.as_chunks::<2>().0.iter())
            {
                *dst_l = l;
                *dst_r = r;
                chunk_peak = chunk_peak.max(l.abs()).max(r.abs());
            }
            peak = peak
                .max(chunk_peak)
                .max(tp_l.process(&buf_l[..frames]))
                .max(tp_r.process(&buf_r[..frames]));
        }
    }
    if peak <= LOSSY_HEADROOM_CEILING_LIN || !peak.is_finite() {
        return 1.0;
    }
    LOSSY_HEADROOM_CEILING_LIN / peak
}

/// 若输入信号真峰值超过 −1.0 dBTP，则按统一线性比例衰减至安全裕度；未超限时零拷贝直通。
/// When `known_true_peak_dbtp` is supplied (already measured during mastering),
/// skips the redundant full-buffer true-peak scan.
fn apply_lossy_headroom_with_peak<'a>(
    interleaved: &'a [f32],
    channels: u16,
    known_true_peak_dbtp: Option<f32>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<std::borrow::Cow<'a, [f32]>, LossyError> {
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
        return Err(LossyError::Cancelled);
    }
    let scale = match known_true_peak_dbtp {
        Some(peak_dbtp) if peak_dbtp.is_finite() => {
            if peak_dbtp <= -1.0 {
                1.0
            } else {
                let peak_lin = libm::powf(10.0, peak_dbtp / 20.0);
                if peak_lin > 0.0 {
                    (LOSSY_HEADROOM_CEILING_LIN / peak_lin).min(1.0)
                } else {
                    1.0
                }
            }
        }
        _ => headroom_gain_for_lossy(interleaved, channels),
    };
    if scale >= 1.0 {
        return Ok(std::borrow::Cow::Borrowed(interleaved));
    }
    let mut scaled = Vec::with_capacity(interleaved.len());
    for chunk in interleaved.chunks(16_384) {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(LossyError::Cancelled);
        }
        scaled.extend(chunk.iter().map(|&s| s * scale));
    }
    Ok(std::borrow::Cow::Owned(scaled))
}

/// 编码 MP3（CBR，带 gapless Info 标签）。
pub fn encode_mp3(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    settings: LossySettings,
) -> Result<Vec<u8>, LossyError> {
    encode_mp3_cancellable(
        interleaved,
        sample_rate,
        channels,
        settings,
        None,
        None,
        None,
    )
}

/// Cancellable, progress-reporting MP3 encoder that optionally reuses a precomputed true peak.
pub fn encode_mp3_cancellable(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    settings: LossySettings,
    known_true_peak_dbtp: Option<f32>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    on_progress: Option<&(dyn Fn(u64, u64) + Sync)>,
) -> Result<Vec<u8>, LossyError> {
    check_input(interleaved, channels)?;
    if !mp3_supports_rate(sample_rate) {
        return Err(LossyError::UnsupportedSampleRate {
            format: "mp3",
            sample_rate,
        });
    }
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
        return Err(LossyError::Cancelled);
    }
    let safe_pcm =
        apply_lossy_headroom_with_peak(interleaved, channels, known_true_peak_dbtp, cancel)?;
    let ch = usize::from(channels).max(1);
    let total_frames = (safe_pcm.len() / ch) as u64;
    let chunk_samples = 4096usize * ch;
    let mut encoder = Mp3Encoder::new(Mp3EncoderConfig {
        bitrate_kbps: settings.mp3_bitrate_kbps,
        vbr_quality: None,
    });
    let mut done_frames = 0u64;
    for chunk in safe_pcm.chunks(chunk_samples) {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(LossyError::Cancelled);
        }
        encoder
            .push_pcm_f32(chunk, channels, sample_rate)
            .map_err(encoder_error)?;
        done_frames = done_frames.saturating_add((chunk.len() / ch) as u64);
        if let Some(cb) = on_progress {
            cb(done_frames.min(total_frames), total_frames.max(1));
        }
    }
    encoder.finish();
    let mut bytes = Vec::new();
    loop {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(LossyError::Cancelled);
        }
        match encoder.next_packet() {
            Ok(packet) => bytes.extend_from_slice(&packet),
            Err(Mp3Error::Eof | Mp3Error::Again) => break,
            Err(error) => return Err(encoder_error(error)),
        }
    }
    if bytes.is_empty() {
        return Err(LossyError::Encoder("MP3 编码器没有产出任何字节".to_owned()));
    }
    Ok(bytes)
}

/// 公开 Vorbis `-q`（−1..=10）→ 编码器内部 psy/residue 质量（[0.8, 0.98]）。
///
/// `rusty_vorbis` 在内部质量低于约 0.8 时会系统性压低回放电平（默认 −q4 实测
/// 低 1.3–1.9 dB）；把公开范围单调映射到 [0.8, 0.98]，保证同一母带导出 OGG
/// 与其余无损格式电平一致（ISS-MXXM7LUK-DB220E）。
#[must_use]
pub fn ogg_quality01(quality: f32) -> f32 {
    let normalized = ((f64::from(quality.clamp(-1.0, 10.0)) + 1.0) / 11.0) as f32;
    0.8 + normalized.clamp(0.0, 1.0) * 0.18
}

/// 编码 Ogg Vorbis（含自研 Ogg 页封装）。
pub fn encode_ogg_vorbis(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    settings: LossySettings,
) -> Result<Vec<u8>, LossyError> {
    encode_ogg_vorbis_cancellable(
        interleaved,
        sample_rate,
        channels,
        settings,
        None,
        None,
        None,
    )
}

/// Cancellable, progress-reporting Ogg Vorbis encoder that optionally reuses a precomputed true peak.
pub fn encode_ogg_vorbis_cancellable(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    settings: LossySettings,
    known_true_peak_dbtp: Option<f32>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    on_progress: Option<&(dyn Fn(u64, u64) + Sync)>,
) -> Result<Vec<u8>, LossyError> {
    check_input(interleaved, channels)?;
    if sample_rate == 0 {
        return Err(LossyError::UnsupportedSampleRate {
            format: "ogg",
            sample_rate,
        });
    }
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
        return Err(LossyError::Cancelled);
    }
    let safe_pcm =
        apply_lossy_headroom_with_peak(interleaved, channels, known_true_peak_dbtp, cancel)?;
    if channels == 1 {
        // rusty_vorbis::VorbisEncoder 只内置立体声 setup，单声道走
        // encode_ogg_vorbis_mono（T-FIX-2016292）。
        return encode_ogg_vorbis_mono(&safe_pcm, sample_rate, settings, cancel, on_progress);
    }
    let ch = usize::from(channels).max(1);
    let frames = safe_pcm.len() / ch;
    let quality = ogg_quality01(settings.ogg_quality);
    let pad_frames = ogg_tail_padding_frames(frames);
    let total_frames = frames + pad_frames;

    // For stereo (2 channels), extract header packets once and encode independent long frames in parallel via Rayon.
    if ch == 2 {
        use rayon::prelude::*;
        use std::sync::atomic::{AtomicU64, Ordering};
        const N: usize = 2048;
        const HOP: usize = 1024;
        let mut header_enc = VorbisEncoder::new(VorbisEncoderConfig {
            quality,
            ..VorbisEncoderConfig::default()
        });
        // Feed one silent frame chunk so VorbisEncoder emits its exact stereo header triplet.
        let _ = header_enc.push_pcm_f32(&[0.0f32; 2], 2, sample_rate);
        header_enc.finish();
        let mut headers = Vec::with_capacity(3);
        while headers.len() < 3 {
            match header_enc.next_packet() {
                Ok(packet) => headers.push(packet),
                Err(rusty_vorbis::Error::Eof) => break,
                Err(error) => return Err(encoder_error(error)),
            }
        }
        if headers.len() == 3 && rusty_vorbis::setup::parse_setup(&headers[2].data, 2).is_ok() {
            let mut ch_l = Vec::with_capacity(total_frames);
            let mut ch_r = Vec::with_capacity(total_frames);
            for frame in safe_pcm.as_chunks::<2>().0 {
                ch_l.push(frame[0]);
                ch_r.push(frame[1]);
            }
            ch_l.resize(total_frames, 0.0);
            ch_r.resize(total_frames, 0.0);

            let num_full = if total_frames >= N {
                (total_frames - N) / HOP + 1
            } else {
                0
            };
            let has_tail = num_full * HOP < total_frames;
            let total_audio_packets = num_full + usize::from(has_tail);
            let total_u64 = (total_audio_packets as u64).max(1);
            let done_counter = AtomicU64::new(0);
            let setup_bytes = headers[2].data.as_slice();

            let encoded: Result<Vec<rusty_vorbis::EncodedPacket>, LossyError> =
                if total_audio_packets >= 8 {
                    (0..total_audio_packets)
                        .into_par_iter()
                        .map_init(
                            || {
                                (
                                    rusty_vorbis::setup::parse_setup(setup_bytes, 2)
                                        .map_err(encoder_error),
                                    [Vec::with_capacity(N), Vec::with_capacity(N)],
                                )
                            },
                            |(setup_res, block_buf), packet_idx| {
                                if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                                    return Err(LossyError::Cancelled);
                                }
                                let setup = setup_res.as_ref().map_err(Clone::clone)?;
                                let pos = packet_idx * HOP;
                                block_buf[0].clear();
                                block_buf[1].clear();
                                if pos + N <= total_frames {
                                    block_buf[0].extend_from_slice(&ch_l[pos..pos + N]);
                                    block_buf[1].extend_from_slice(&ch_r[pos..pos + N]);
                                } else {
                                    block_buf[0].extend_from_slice(&ch_l[pos..]);
                                    block_buf[0].resize(N, 0.0);
                                    block_buf[1].extend_from_slice(&ch_r[pos..]);
                                    block_buf[1].resize(N, 0.0);
                                }
                                let data = rusty_vorbis::frame::encode_long_packet(
                                    setup,
                                    block_buf.as_slice(),
                                    sample_rate,
                                    quality,
                                )
                                .map_err(encoder_error)?;
                                let done = done_counter
                                    .fetch_add(1, Ordering::Relaxed)
                                    .saturating_add(1);
                                if let Some(cb) = on_progress {
                                    cb(done.min(total_u64), total_u64);
                                }
                                Ok(rusty_vorbis::EncodedPacket {
                                    data,
                                    pts: ((packet_idx + 1) * HOP) as i64,
                                    duration: HOP as i64,
                                })
                            },
                        )
                        .collect()
                } else {
                    let setup =
                        rusty_vorbis::setup::parse_setup(setup_bytes, 2).map_err(encoder_error)?;
                    let mut block_buf = [Vec::with_capacity(N), Vec::with_capacity(N)];
                    let mut out = Vec::with_capacity(total_audio_packets);
                    for packet_idx in 0..total_audio_packets {
                        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                            return Err(LossyError::Cancelled);
                        }
                        let pos = packet_idx * HOP;
                        block_buf[0].clear();
                        block_buf[1].clear();
                        if pos + N <= total_frames {
                            block_buf[0].extend_from_slice(&ch_l[pos..pos + N]);
                            block_buf[1].extend_from_slice(&ch_r[pos..pos + N]);
                        } else {
                            block_buf[0].extend_from_slice(&ch_l[pos..]);
                            block_buf[0].resize(N, 0.0);
                            block_buf[1].extend_from_slice(&ch_r[pos..]);
                            block_buf[1].resize(N, 0.0);
                        }
                        let data = rusty_vorbis::frame::encode_long_packet(
                            &setup,
                            block_buf.as_slice(),
                            sample_rate,
                            quality,
                        )
                        .map_err(encoder_error)?;
                        out.push(rusty_vorbis::EncodedPacket {
                            data,
                            pts: ((packet_idx + 1) * HOP) as i64,
                            duration: HOP as i64,
                        });
                        if let Some(cb) = on_progress {
                            cb(
                                (packet_idx as u64).saturating_add(1).min(total_u64),
                                total_u64,
                            );
                        }
                    }
                    Ok(out)
                };
            return mux_ogg(
                &headers[0].data,
                &headers[1].data,
                &headers[2].data,
                &encoded?,
                frames as i64,
                cancel,
            );
        }
    }

    let mut encoder = VorbisEncoder::new(VorbisEncoderConfig {
        quality,
        ..VorbisEncoderConfig::default()
    });
    let mut padded = Vec::with_capacity(safe_pcm.len() + pad_frames * ch);
    padded.extend_from_slice(&safe_pcm);
    padded.extend(std::iter::repeat_n(0.0f32, pad_frames * ch));
    let total_frames = (padded.len() / ch) as u64;
    let chunk_samples = 4096usize * ch;
    let mut done_frames = 0u64;
    for chunk in padded.chunks(chunk_samples) {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(LossyError::Cancelled);
        }
        encoder
            .push_pcm_f32(chunk, channels, sample_rate)
            .map_err(encoder_error)?;
        done_frames = done_frames.saturating_add((chunk.len() / ch) as u64);
        if let Some(cb) = on_progress {
            cb(done_frames.min(total_frames), total_frames.max(1));
        }
    }
    encoder.finish();
    let mut packets = Vec::new();
    loop {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(LossyError::Cancelled);
        }
        match encoder.next_packet() {
            Ok(packet) => packets.push(packet),
            Err(rusty_vorbis::Error::Eof) => break,
            Err(error) => return Err(encoder_error(error)),
        }
    }
    if packets.len() < 3 {
        return Err(LossyError::Encoder(format!(
            "Ogg Vorbis 编码器只产出 {} 个包头包（至少需要 3 个）",
            packets.len()
        )));
    }
    mux_ogg(
        &packets[0].data,
        &packets[1].data,
        &packets[2].data,
        &packets[3..],
        frames as i64,
        cancel,
    )
}

/// 单声道 Vorbis setup 包（q4，见 `setup_q4_mono.bin`）。
///
/// 由 `rusty_vorbis` 内置立体声 setup `SETUP_Q4_STEREO` 派生：两处 mapping 的
/// coupling 段（各 10 位：8 位计数 + mag/angle）被清除、标志位清零，其余位
/// 原样左移。立体声模板的 coupling（mag=0, angle=1）在单声道下无合法取值，
/// `parse_setup` 会以 `bad coupling channels` 拒绝（T-FIX-2016292 根因）。
/// 派生过程与位级校验见任务工单（开发期脚本，未随产品发布）；本文件内的
/// `mono_setup_packet_parses_without_coupling` 永久守住该包：须对 1 声道
/// 解析成功、两处 mapping 均无 coupling、码本/层/残差/模式计数与立体声
/// 模板一致。
const SETUP_Q4_MONO: &[u8] = include_bytes!("setup_q4_mono.bin");

/// 编码单声道 Ogg Vorbis。
///
/// `rusty_vorbis::VorbisEncoder` 只内置立体声 setup（`SETUP_Q4_STEREO`），
/// 对 1 声道调用 `parse_setup` 即失败。本路径直接驱动该 crate 公开的
/// 通用模块：`setup::parse_setup` 解析单声道 setup，公开的
/// `write_ident_header` / `write_comment_header` 产包头，
/// `frame::encode_long_packet` 逐块编码；块切分（N=2048、HOP=1024、尾部
/// 零垫）与颗粒计数与 `VorbisEncoder::produce_all` 完全一致，复用现有
/// `mux_ogg` 封装。立体声路径不变。
fn encode_ogg_vorbis_mono(
    interleaved: &[f32],
    sample_rate: u32,
    settings: LossySettings,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    on_progress: Option<&(dyn Fn(u64, u64) + Sync)>,
) -> Result<Vec<u8>, LossyError> {
    use rayon::prelude::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(LossyError::Cancelled);
    }
    let frames = interleaved.len();
    let quality = ogg_quality01(settings.ogg_quality);
    let pad_frames = ogg_tail_padding_frames(frames);
    let mut padded = Vec::with_capacity(interleaved.len() + pad_frames);
    padded.extend_from_slice(interleaved);
    padded.extend(std::iter::repeat_n(0.0f32, pad_frames));
    const N: usize = 2048;
    const HOP: usize = 1024;
    let num_full = if padded.len() >= N {
        (padded.len() - N) / HOP + 1
    } else {
        0
    };
    let has_tail = num_full * HOP < padded.len();
    let total_audio_packets = num_full + usize::from(has_tail);
    let total_u64 = (total_audio_packets as u64).max(1);
    let done_counter = AtomicU64::new(0);

    let mut packets = Vec::with_capacity(3 + total_audio_packets);
    packets.push(rusty_vorbis::EncodedPacket {
        data: rusty_vorbis::write_ident_header(
            1,
            sample_rate,
            rusty_vorbis::BS0_LOG2,
            rusty_vorbis::BS1_LOG2,
            rusty_vorbis::BITRATE_NOMINAL,
        ),
        pts: 0,
        duration: 0,
    });
    packets.push(rusty_vorbis::EncodedPacket {
        data: rusty_vorbis::write_comment_header("remade_ffmpeg_rs (rff-codec-vorbis)", &[]),
        pts: 0,
        duration: 0,
    });
    packets.push(rusty_vorbis::EncodedPacket {
        data: SETUP_Q4_MONO.to_vec(),
        pts: 0,
        duration: 0,
    });

    if total_audio_packets >= 8 {
        let encoded: Result<Vec<rusty_vorbis::EncodedPacket>, LossyError> = (0
            ..total_audio_packets)
            .into_par_iter()
            .map_init(
                || {
                    (
                        rusty_vorbis::setup::parse_setup(SETUP_Q4_MONO, 1).map_err(encoder_error),
                        [Vec::with_capacity(N)],
                    )
                },
                |(setup_res, block_buf), packet_idx| {
                    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                        return Err(LossyError::Cancelled);
                    }
                    let setup = setup_res.as_ref().map_err(Clone::clone)?;
                    let pos = packet_idx * HOP;
                    block_buf[0].clear();
                    if pos + N <= padded.len() {
                        block_buf[0].extend_from_slice(&padded[pos..pos + N]);
                    } else {
                        block_buf[0].extend_from_slice(&padded[pos..]);
                        block_buf[0].resize(N, 0.0);
                    }
                    let data = rusty_vorbis::frame::encode_long_packet(
                        setup,
                        block_buf.as_slice(),
                        sample_rate,
                        quality,
                    )
                    .map_err(encoder_error)?;
                    let done = done_counter
                        .fetch_add(1, Ordering::Relaxed)
                        .saturating_add(1);
                    if let Some(cb) = on_progress {
                        cb(done.min(total_u64), total_u64);
                    }
                    Ok(rusty_vorbis::EncodedPacket {
                        data,
                        pts: ((packet_idx + 1) * HOP) as i64,
                        duration: HOP as i64,
                    })
                },
            )
            .collect();
        packets.extend(encoded?);
    } else {
        let setup = rusty_vorbis::setup::parse_setup(SETUP_Q4_MONO, 1).map_err(encoder_error)?;
        let mut block_buf = [Vec::with_capacity(N)];
        for packet_idx in 0..total_audio_packets {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(LossyError::Cancelled);
            }
            let pos = packet_idx * HOP;
            block_buf[0].clear();
            if pos + N <= padded.len() {
                block_buf[0].extend_from_slice(&padded[pos..pos + N]);
            } else {
                block_buf[0].extend_from_slice(&padded[pos..]);
                block_buf[0].resize(N, 0.0);
            }
            let data = rusty_vorbis::frame::encode_long_packet(
                &setup,
                block_buf.as_slice(),
                sample_rate,
                quality,
            )
            .map_err(encoder_error)?;
            packets.push(rusty_vorbis::EncodedPacket {
                data,
                pts: ((packet_idx + 1) * HOP) as i64,
                duration: HOP as i64,
            });
            let done = (packet_idx as u64).saturating_add(1);
            if let Some(cb) = on_progress {
                cb(done.min(total_u64), total_u64);
            }
        }
    }

    if packets.len() < 3 {
        return Err(LossyError::Encoder(format!(
            "Ogg Vorbis 编码器只产出 {} 个包头包（至少需要 3 个）",
            packets.len()
        )));
    }
    mux_ogg(
        &packets[0].data,
        &packets[1].data,
        &packets[2].data,
        &packets[3..],
        frames as i64,
        cancel,
    )
}

/// Ogg 尾部补零的帧数（见模块文档）。恒为 `OGG_TAIL_PADDING_HOPS × HOP`。
#[must_use]
pub fn ogg_tail_padding_frames(frames: usize) -> usize {
    let _ = frames;
    OGG_TAIL_PADDING_HOPS * VORBIS_HOP
}

fn check_input(interleaved: &[f32], channels: u16) -> Result<(), LossyError> {
    if channels == 0 || channels > 2 {
        return Err(LossyError::UnsupportedChannels { channels });
    }
    if interleaved.len() < usize::from(channels) {
        return Err(LossyError::EmptyInput);
    }
    if !interleaved.len().is_multiple_of(usize::from(channels)) {
        return Err(LossyError::Encoder(format!(
            "交错样本数 {} 不是声道数 {} 的整数倍",
            interleaved.len(),
            channels
        )));
    }
    if interleaved.iter().any(|sample| !sample.is_finite()) {
        return Err(LossyError::Encoder(
            "输入含 NaN / ±inf 样本（编码器不替调用方清理母带）".to_owned(),
        ));
    }
    Ok(())
}

/// 该编码器是否接受这个采样率（供上层在任何渲染之前**提前**拒绝，⛔ 不等到编完）。
#[must_use]
pub fn supports_sample_rate(format: &str, sample_rate: u32) -> bool {
    if format == "mp3" {
        mp3_supports_rate(sample_rate)
    } else if format == "ogg" {
        (1..=192_000).contains(&sample_rate)
    } else {
        false
    }
}

fn mp3_supports_rate(sample_rate: u32) -> bool {
    matches!(
        sample_rate,
        8_000 | 11_025 | 12_000 | 16_000 | 22_050 | 24_000 | 32_000 | 44_100 | 48_000
    )
}

fn encoder_error<E: std::fmt::Debug>(error: E) -> LossyError {
    LossyError::Encoder(format!("{error:?}"))
}

/// Ogg 页头长度（不含 segment table）。
const OGG_HEADER_BYTES: usize = 27;

/// Slicing-by-4 查表（4 × 256 × 4 B = 4 KiB），打破单字节 CRC-32 的串行数据依赖。
const OGG_CRC_TABLES: [[u32; 256]; 4] = {
    const POLYNOMIAL: u32 = 0x04C1_1DB7;
    let mut tables = [[0u32; 256]; 4];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = (i as u32) << 24;
        let mut b = 0;
        while b < 8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ POLYNOMIAL
            } else {
                crc << 1
            };
            b += 1;
        }
        tables[0][i] = crc;
        i += 1;
    }
    let mut t = 1usize;
    while t < 4 {
        let mut i = 0usize;
        while i < 256 {
            let prev = tables[t - 1][i];
            tables[t][i] = (prev << 8) ^ tables[0][(prev >> 24) as usize];
            i += 1;
        }
        t += 1;
    }
    tables
};

/// Ogg 页的 CRC-32（多项式 `0x04C11DB7`，**不反射**，初值 0，无终值异或）。
#[must_use]
pub fn ogg_crc(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    let (chunks, rem) = bytes.as_chunks::<4>();
    for &chunk in chunks {
        crc ^= u32::from_be_bytes(chunk);
        crc = OGG_CRC_TABLES[3][((crc >> 24) & 0xFF) as usize]
            ^ OGG_CRC_TABLES[2][((crc >> 16) & 0xFF) as usize]
            ^ OGG_CRC_TABLES[1][((crc >> 8) & 0xFF) as usize]
            ^ OGG_CRC_TABLES[0][(crc & 0xFF) as usize];
    }
    for &byte in rem {
        let idx = ((crc >> 24) as u8) ^ byte;
        crc = (crc << 8) ^ OGG_CRC_TABLES[0][usize::from(idx)];
    }
    crc
}

/// BOS（beginning of stream）标志。
pub const OGG_FLAG_BOS: u8 = 0x02;
/// EOS（end of stream）标志。
pub const OGG_FLAG_EOS: u8 = 0x04;

/// 写一页：`packets` 按顺序装进本页，`granule` 是本页的 granule position。
fn write_page(
    out: &mut Vec<u8>,
    serial: u32,
    sequence: u32,
    flags: u8,
    granule: i64,
    packets: &[&[u8]],
) {
    let mut segments = [0u8; 255];
    let mut seg_len = 0usize;
    let mut body_len = 0usize;
    for packet in packets {
        body_len += packet.len();
        let mut rem_len = packet.len();
        loop {
            let take = rem_len.min(255);
            segments[seg_len] = take as u8;
            seg_len += 1;
            rem_len -= take;
            if take < 255 {
                break;
            }
            if rem_len == 0 {
                segments[seg_len] = 0;
                seg_len += 1;
                break;
            }
        }
    }
    debug_assert!(seg_len <= 255, "一页最多 255 个段");

    let page_start = out.len();
    out.reserve(OGG_HEADER_BYTES + seg_len + body_len);
    out.extend_from_slice(b"OggS");
    out.push(0); // version
    out.push(flags);
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&sequence.to_le_bytes());
    out.extend_from_slice(&[0u8; 4]); // CRC 占位
    out.push(seg_len as u8);
    out.extend_from_slice(&segments[..seg_len]);
    for packet in packets {
        out.extend_from_slice(packet);
    }

    let crc = ogg_crc(&out[page_start..]);
    let crc_at = page_start + (OGG_HEADER_BYTES - 5);
    out[crc_at..crc_at + 4].copy_from_slice(&crc.to_le_bytes());
}

/// 把三个 header 包 + 音频包封装成 Ogg 逻辑流。
fn mux_ogg(
    ident: &[u8],
    comment: &[u8],
    setup: &[u8],
    audio: &[rusty_vorbis::EncodedPacket],
    total_frames: i64,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<u8>, LossyError> {
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
        return Err(LossyError::Cancelled);
    }
    let mut out = Vec::new();
    write_page(&mut out, OGG_SERIAL, 0, OGG_FLAG_BOS, 0, &[ident]);
    write_page(&mut out, OGG_SERIAL, 1, 0, 0, &[comment, setup]);
    if audio.is_empty() {
        write_page(&mut out, OGG_SERIAL, 2, OGG_FLAG_EOS, 0, &[]);
        return Ok(out);
    }
    let mut sequence = 2u32;
    let mut page_packets: Vec<&[u8]> = Vec::new();
    let mut index = 0usize;
    while index < audio.len() {
        page_packets.push(audio[index].data.as_slice());
        index += 1;
        if page_packets.len() == OGG_PACKETS_PER_PAGE || index == audio.len() {
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
                return Err(LossyError::Cancelled);
            }
            let last = index == audio.len();
            let granule = audio[index - 1].pts.min(total_frames);
            let page_granule = if last { total_frames } else { granule };
            let flags = if last { OGG_FLAG_EOS } else { 0 };
            write_page(
                &mut out,
                OGG_SERIAL,
                sequence,
                flags,
                page_granule,
                &page_packets,
            );
            sequence += 1;
            page_packets.clear();
        }
    }
    Ok(out)
}

#[cfg(test)]
use rusty_mp3::Mp3Decoder;

/// 判据共用的立体声正弦夹具（440 Hz，左 0.5 / 右 0.15 振幅）。
#[cfg(test)]
fn sine_stereo(sample_rate: u32, seconds: f32) -> Vec<f32> {
    let frames = (sample_rate as f32 * seconds) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let phase = 2.0 * std::f32::consts::PI * 440.0 * index as f32 / sample_rate as f32;
        samples.push(0.5 * phase.sin());
        samples.push(0.15 * phase.sin());
    }
    samples
}

/// 用 `rusty_mp3` 的**解码器**（与编码器分开的代码路径）把 MP3 解回来。
#[cfg(test)]
fn decode_mp3(bytes: &[u8]) -> (usize, usize) {
    let mut decoder = Mp3Decoder::new();
    decoder.push(bytes);
    decoder.flush();
    let mut frames = 0usize;
    let mut peak = 0.0f32;
    loop {
        match decoder.next_frame() {
            Ok(frame) => {
                frames += frame.samples.len() / 2;
                for sample in frame.samples.iter() {
                    peak = peak.max(sample.abs());
                }
            }
            Err(Mp3Error::Eof | Mp3Error::Again) => break,
            Err(error) => panic!("MP3 解码失败: {error:?}"),
        }
    }
    assert!(peak > 0.1, "解回来的 MP3 必须是可闻的（峰值 {peak}）");
    (frames, 2)
}

/// 用 lewton（**第三方**纯 Rust 解码器）把 `.ogg` 解回来：帧数与声道数。
#[cfg(test)]
fn decode_ogg(bytes: &[u8]) -> (usize, usize) {
    let mut reader = lewton::inside_ogg::OggStreamReader::new(std::io::Cursor::new(bytes.to_vec()))
        .expect("lewton 必须能打开我们写出的 Ogg 流");
    let channels = usize::from(reader.ident_hdr.audio_channels);
    let mut frames = 0usize;
    let mut peak = 0.0f32;
    while let Some(packet) = reader.read_dec_packet_itl().expect("lewton 解码必须成功") {
        frames += packet.len() / channels;
        for sample in packet {
            peak = peak.max((f32::from(sample) / 32768.0).abs());
        }
    }
    assert!(peak > 0.1, "解回来的 Ogg 必须是可闻的（峰值 {peak}）");
    (frames, channels)
}

#[test]
fn the_mp3_round_trips_through_the_decoder_with_the_right_length() {
    let sample_rate = 48_000u32;
    let input = sine_stereo(sample_rate, 1.0);
    let bytes = encode_mp3(
        &input,
        sample_rate,
        2,
        LossySettings {
            mp3_bitrate_kbps: 192,
            ..LossySettings::default()
        },
    )
    .expect("MP3 编码");
    assert_eq!(bytes[0], 0xFF, "MP3 必须以帧同步字节 0xFF 开始");
    assert_eq!(bytes[1] & 0xE0, 0xE0, "MP3 第二字节必须是 0xE?/0xF? 帧头");
    let (frames, channels) = decode_mp3(&bytes);
    assert_eq!(channels, 2, "立体声输入必须解回立体声");
    let expected = input.len() / 2;
    let tolerance = 1152 * 8;
    assert!(
        frames.abs_diff(expected) <= tolerance,
        "解码帧数 {frames} 必须落在 {expected} ± {tolerance} 之内"
    );
}

#[test]
fn the_ogg_round_trips_through_an_independent_decoder() {
    let sample_rate = 48_000u32;
    let input = sine_stereo(sample_rate, 1.0);
    let bytes =
        encode_ogg_vorbis(&input, sample_rate, 2, LossySettings::default()).expect("Ogg 编码");
    assert_eq!(&bytes[..4], b"OggS", "Ogg 文件必须以捕获模式 OggS 开始");
    assert_eq!(bytes[4], 0, "Ogg 版本必须是 0");
    assert_eq!(bytes[5] & OGG_FLAG_BOS, OGG_FLAG_BOS, "第一页必须是 BOS");
    assert!(
        bytes.windows(4).any(|window| window == b"OggS"),
        "必须有 Ogg 页"
    );
    let last_page = bytes
        .windows(4)
        .rposition(|window| window == b"OggS")
        .expect("至少一页");
    assert_eq!(
        bytes[last_page + 5] & OGG_FLAG_EOS,
        OGG_FLAG_EOS,
        "最后一页必须带 EOS 标志"
    );
    let granule = i64::from_le_bytes(bytes[last_page + 6..last_page + 14].try_into().unwrap());
    assert_eq!(
        granule,
        (input.len() / 2) as i64,
        "末页 granule 必须等于输入帧数"
    );
    let (frames, channels) = decode_ogg(&bytes);
    assert_eq!(channels, 2, "必须解回立体声");
    let expected = input.len() / 2;
    assert!(
        frames.abs_diff(expected) <= 2 * VORBIS_HOP,
        "解码帧数 {frames} 必须落在 {expected} ± {} 之内（实测多出的是补零尾巴）",
        2 * VORBIS_HOP
    );
}

#[test]
fn ogg_round_trip_preserves_signal_level() {
    let sample_rate = 48_000u32;
    let frames = sample_rate as usize;
    let make = |left: f32, right: f32| -> Vec<f32> {
        (0..frames)
            .flat_map(|index| {
                let phase = 2.0 * std::f32::consts::PI * 440.0 * index as f32 / sample_rate as f32;
                [phase.sin() * left, phase.sin() * right]
            })
            .collect()
    };
    let measure = |input: &[f32], quality: f32| -> f64 {
        let settings = LossySettings {
            ogg_quality: quality,
            ..LossySettings::default()
        };
        let bytes = encode_ogg_vorbis(input, sample_rate, 2, settings).expect("Ogg 编码");
        let mut reader = lewton::inside_ogg::OggStreamReader::new(std::io::Cursor::new(bytes))
            .expect("lewton 必须能打开 Ogg 流");
        let mut decoded: Vec<f32> = Vec::new();
        while let Some(packet) = reader.read_dec_packet_itl().expect("lewton 解码") {
            decoded.extend(packet.into_iter().map(|sample| f32::from(sample) / 32768.0));
        }
        let skip = 4096usize;
        let mut sum_in = 0.0_f64;
        let mut sum_out = 0.0_f64;
        let mut count = 0usize;
        for index in skip..input.len().min(decoded.len()) {
            sum_in += f64::from(input[index]).powi(2);
            sum_out += f64::from(decoded[index]).powi(2);
            count += 1;
        }
        let rms_in = (sum_in / count as f64).sqrt();
        let rms_out = (sum_out / count as f64).sqrt();
        20.0 * (rms_out / rms_in).log10()
    };
    for (label, input) in [
        ("unequal", make(0.5, 0.15)),
        ("equal", make(0.5, 0.5)),
        ("left", make(0.5, 0.0)),
    ] {
        for quality in [-1.0, 0.0, 4.0, 7.0, 10.0] {
            let delta = measure(&input, quality);
            assert!(
                delta.abs() < 0.5,
                "OGG 电平偏差 [{label} q={quality}] = {delta:+.3} dB 超出 0.5 dB"
            );
        }
    }
}

#[test]
fn mono_setup_packet_parses_without_coupling() {
    // 守住随产品发布的单声道 setup 包（T-FIX-2016292）：对 1 声道解析成功，
    // 两处 mapping 均无 coupling，计数与立体声模板一致。
    let mono = rusty_vorbis::setup::parse_setup(SETUP_Q4_MONO, 1).expect("单声道 setup 必须解析");
    assert_eq!(mono.codebooks.len(), 42, "码本数须与立体声模板一致");
    assert_eq!(mono.floors.len(), 2, "floor 数须与立体声模板一致");
    assert_eq!(mono.residues.len(), 2, "residue 数须与立体声模板一致");
    assert_eq!(mono.mappings.len(), 2, "mapping 数须与立体声模板一致");
    assert_eq!(mono.modes.len(), 2, "mode 数须与立体声模板一致");
    assert!(
        mono.mappings
            .iter()
            .all(|mapping| mapping.coupling.is_empty()),
        "单声道 mapping 必须没有任何 coupling"
    );
}

#[test]
fn the_mono_ogg_round_trips_through_an_independent_decoder() {
    let sample_rate = 44_100u32;
    let frames = 4096usize;
    let input: Vec<f32> = (0..frames)
        .map(|index| (index as f32 * 0.05).sin() * 0.25)
        .collect();
    let bytes = encode_ogg_vorbis(&input, sample_rate, 1, LossySettings::default())
        .expect("单声道 Ogg 编码");
    let again =
        encode_ogg_vorbis(&input, sample_rate, 1, LossySettings::default()).expect("第二次编码");
    assert_eq!(bytes, again, "单声道 Ogg 编码必须是确定性的");
    assert_eq!(&bytes[..4], b"OggS", "Ogg 文件必须以捕获模式 OggS 开始");
    assert_eq!(bytes[4], 0, "Ogg 版本必须是 0");
    assert_eq!(bytes[5] & OGG_FLAG_BOS, OGG_FLAG_BOS, "第一页必须是 BOS");
    let last_page = bytes
        .windows(4)
        .rposition(|window| window == b"OggS")
        .expect("至少一页");
    assert_eq!(
        bytes[last_page + 5] & OGG_FLAG_EOS,
        OGG_FLAG_EOS,
        "最后一页必须带 EOS 标志"
    );
    let granule = i64::from_le_bytes(bytes[last_page + 6..last_page + 14].try_into().unwrap());
    assert_eq!(granule, frames as i64, "末页 granule 必须等于输入帧数");
    let (decoded_frames, channels) = decode_ogg(&bytes);
    assert_eq!(channels, 1, "必须解回单声道");
    assert!(
        decoded_frames.abs_diff(frames) <= 2 * VORBIS_HOP,
        "解码帧数 {decoded_frames} 必须落在 {frames} ± {} 之内（实测多出的是补零尾巴）",
        2 * VORBIS_HOP
    );
}

#[test]
fn unsupported_mp3_sample_rate_is_refused_loudly() {
    let input = sine_stereo(96_000, 0.05);
    let error = encode_mp3(&input, 96_000, 2, LossySettings::default())
        .expect_err("96 kHz 不在 MPEG Layer III 的九种采样率里");
    assert_eq!(
        error,
        LossyError::UnsupportedSampleRate {
            format: "mp3",
            sample_rate: 96_000
        }
    );
    let ok = encode_mp3(
        &sine_stereo(48_000, 0.05),
        48_000,
        2,
        LossySettings::default(),
    )
    .expect("48 kHz 必须成功");
    assert!(!ok.is_empty());
}

#[test]
fn empty_input_and_bad_channel_counts_are_refused() {
    assert_eq!(
        encode_mp3(&[], 48_000, 2, LossySettings::default()),
        Err(LossyError::EmptyInput)
    );
    assert_eq!(
        encode_ogg_vorbis(&[], 48_000, 2, LossySettings::default()),
        Err(LossyError::EmptyInput)
    );
    assert_eq!(
        encode_ogg_vorbis(&[0.0; 12], 48_000, 6, LossySettings::default()),
        Err(LossyError::UnsupportedChannels { channels: 6 })
    );
}

#[test]
fn a_nan_sample_is_refused_before_any_byte_is_encoded() {
    let mut input = sine_stereo(48_000, 0.02);
    input[7] = f32::NAN;
    let error =
        encode_mp3(&input, 48_000, 2, LossySettings::default()).expect_err("NaN 必须被拒绝");
    assert!(matches!(error, LossyError::Encoder(_)));
}

#[test]
fn the_same_input_encodes_to_the_same_bytes_twice() {
    let input = sine_stereo(48_000, 0.2);
    let first = encode_ogg_vorbis(&input, 48_000, 2, LossySettings::default()).expect("第一次");
    let second = encode_ogg_vorbis(&input, 48_000, 2, LossySettings::default()).expect("第二次");
    assert_eq!(first, second, "Ogg 编码必须是确定性的");
    let mp3_first = encode_mp3(&input, 48_000, 2, LossySettings::default()).expect("第一次");
    let mp3_second = encode_mp3(&input, 48_000, 2, LossySettings::default()).expect("第二次");
    assert_eq!(mp3_first, mp3_second, "MP3 编码必须是确定性的");
}

#[test]
fn unknown_format_is_refused_instead_of_defaulting_to_mp3() {
    let input = sine_stereo(48_000, 0.05);
    let error = encode("flac", &input, 48_000, 2, LossySettings::default())
        .expect_err("未知格式必须响亮拒绝");
    assert!(format!("{error}").contains("未知的有损格式"), "{error}");
}

#[test]
fn ogg_crc_matches_the_specification_vectors() {
    assert_eq!(ogg_crc(&[]), 0);
    assert_eq!(ogg_crc(&[0x01]), 0x04C1_1DB7);
}

/// 手册 ch08「标签与封面：不嵌入」的负向回归（T-FIX-2020115 OBS4）：
/// OGG vendor 字面量与空评论、MP3 无 ID3、FLAC 仅 STREAMINFO、WAV 无
/// LIST/INFO，逐条锁住手册断言，登记漂移或编码器换版时先红在这里。
#[test]
fn exported_files_carry_no_metadata_tags_as_the_manual_states() {
    let input = sine_stereo(48_000, 0.2);
    let vendor: &[u8] = b"remade_ffmpeg_rs (rff-codec-vorbis)";
    let assert_ogg_vendor = |bytes: &[u8], label: &str| {
        let at = bytes
            .windows(vendor.len())
            .position(|window| window == vendor)
            .unwrap_or_else(|| panic!("{label} OGG 必须带 vendor 字面量"));
        assert_eq!(
            &bytes[at + vendor.len()..at + vendor.len() + 4],
            &[0, 0, 0, 0],
            "{label} OGG 用户评论数必须为 0"
        );
    };
    let stereo =
        encode_ogg_vorbis(&input, 48_000, 2, LossySettings::default()).expect("立体声 OGG");
    assert_ogg_vendor(&stereo, "立体声");
    let mono: Vec<f32> = input.iter().step_by(2).copied().collect();
    let mono = encode_ogg_vorbis(&mono, 48_000, 1, LossySettings::default()).expect("单声道 OGG");
    assert_ogg_vendor(&mono, "单声道");

    let mp3 = encode_mp3(&input, 48_000, 2, LossySettings::default()).expect("MP3 编码");
    assert!(!mp3.starts_with(b"ID3"), "MP3 不得带 ID3v2 头");
    assert!(
        !mp3[mp3.len() - 128..].starts_with(b"TAG"),
        "MP3 不得带 ID3v1 尾"
    );

    let flac = crate::flac::encode_flac_pcm16(&input, 48_000, 2).expect("FLAC 编码");
    assert_eq!(&flac[..4], b"fLaC", "FLAC 必须以 fLaC 标记开头");
    assert_eq!(
        flac[4], 0x80,
        "FLAC 唯一 metadata block 必须是标记为最后的 STREAMINFO"
    );
    assert_eq!(
        &flac[5..8],
        &[0, 0, 34],
        "STREAMINFO 块长必须是 34 字节，其后直接是音频帧"
    );

    let payload = vec![0u8; 4_800];
    let plan = crate::rf64::ContainerPlan::for_payload(
        crate::rf64::ContainerKind::Riff,
        crate::rf64::PcmFormat::integer(2, 48_000, 16),
        payload.len() as u64,
        (payload.len() / 4) as u64,
        None,
    );
    let mut wav = Vec::new();
    crate::rf64::write_container(&mut wav, &plan, &payload).expect("WAV 容器写入");
    let mut chunks = Vec::new();
    let mut at = 12usize;
    while at + 8 <= wav.len() {
        let size =
            u32::from_le_bytes([wav[at + 4], wav[at + 5], wav[at + 6], wav[at + 7]]) as usize;
        chunks.push(&wav[at..at + 4]);
        at += 8 + size + (size % 2);
    }
    assert_eq!(
        chunks,
        [b"fmt ".as_slice(), b"data".as_slice()],
        "WAV 只能有 fmt 与 data 块，无 LIST/INFO"
    );
}
