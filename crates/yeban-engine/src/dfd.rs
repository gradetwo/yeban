//! SFZ **磁盘流式读取（DFD — Direct-From-Disk Streaming）**引擎。
//!
//! # 架构设计
//! - **头部预载（Preload Head）**：大于 [`DEFAULT_DFD_THRESHOLD_FRAMES`] 的长 WAV 样本在装载期
//!   仅将前 [`DEFAULT_DFD_PRELOAD_FRAMES`] 帧（默认 32,768 帧 ≈ 682 ms @ 48 kHz）读入内存，
//!   大幅降低大型管弦/钢琴音色库的常驻内存与冷加载耗时。
//! - **实时线程零分配、零锁**：音频线程在触发 DFD 声部时从预分配槽池无锁认领一个
//!   [`DfdStreamHandle`]，向无锁多生产者请求队列推入预取任务；播放超过 `preload_frames` 后
//!   直接无锁读取槽内环形缓冲，当余量低于低水位时自动投递下一块续读请求。若磁盘暂时滞后，
//!   实时线程绝不阻塞，输出静音 `0.0` 并递增原子欠载计数 `underruns`。
//! - **后台 I/O 线程**：维护轻量文件句柄 LRU 缓存（避免每次续读重复 `open`），直接按
//!   `data_offset + start_frame * frame_bytes` O(1) 定位读取 PCM16/PCM24/PCM32/Float32 并
//!   写入槽位环形缓冲，全程复用单块临时字节缓冲，零每请求堆分配。

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

/// 默认预载头部帧数（32,768 帧 ≈ 682 ms @ 48 kHz），覆盖磁盘寻道延迟。
pub const DEFAULT_DFD_PRELOAD_FRAMES: usize = 32_768;

/// 默认启用 DFD 的样本长度阈值（65,536 帧 ≈ 1.36 s @ 48 kHz）；短于该值全量驻留内存。
pub const DEFAULT_DFD_THRESHOLD_FRAMES: usize = 65_536;

/// 每个流式声部槽的默认环形缓冲帧数（65,536 帧 × 双声道 × 4B = 512 KB）。
pub const DEFAULT_DFD_BUFFER_FRAMES: usize = 65_536;

/// 单次后台磁盘续读块大小（16,384 帧 ≈ 341 ms @ 48 kHz）。
pub const DEFAULT_DFD_REFILL_CHUNK_FRAMES: usize = 16_384;

/// 触发后台续读的低水位（剩余可读帧数低于 24,576 帧 ≈ 512 ms 时发起续读）。
pub const DEFAULT_DFD_LOW_WATERMARK_FRAMES: usize = 24_576;

/// 默认并发 DFD 流式声部槽数量（预分配）。
pub const DEFAULT_DFD_STREAM_SLOTS: usize = 128;

/// 无锁请求队列容量（必须为 2 的幂）。
const REQUEST_QUEUE_CAPACITY: usize = 512;
const REQUEST_QUEUE_MASK: usize = REQUEST_QUEUE_CAPACITY - 1;

/// 后台 I/O 线程文件句柄 LRU 缓存容量。
const FILE_CACHE_CAPACITY: usize = 64;

const SLOT_FREE: u8 = 0;
const SLOT_ACTIVE: u8 = 1;

const REQ_EMPTY: u8 = 0;
const REQ_WRITING: u8 = 1;
const REQ_READY: u8 = 2;

/// 支持 O(1) 直接定位解码的无压缩 PCM/Float 编码格式（WAV 小端 + AIFF/AIFC 大端/小端）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DfdPcmFormat {
    /// 16-bit 有符号小端整数 PCM。
    Pcm16Le,
    /// 24-bit 有符号小端整数 PCM（3 字节打包）。
    Pcm24Le,
    /// 32-bit 有符号小端整数 PCM。
    Pcm32Le,
    /// 32-bit IEEE 754 小端浮点 PCM。
    Float32Le,
    /// 16-bit 有符号大端整数 PCM（AIFF）。
    Pcm16Be,
    /// 24-bit 有符号大端整数 PCM（AIFF 3 字节打包）。
    Pcm24Be,
    /// 32-bit 有符号大端整数 PCM（AIFF）。
    Pcm32Be,
    /// 32-bit IEEE 754 大端浮点 PCM（AIFC `fl32`/`FL32`）。
    Float32Be,
    /// 无损压缩 FLAC（通过 symphonia 精确 seek 流式解码）。
    Flac,
}

impl DfdPcmFormat {
    /// 每个采样（单声道）的字节数。
    #[must_use]
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Pcm16Le | Self::Pcm16Be => 2,
            Self::Pcm24Le | Self::Pcm24Be => 3,
            Self::Pcm32Le | Self::Float32Le | Self::Pcm32Be | Self::Float32Be => 4,
            Self::Flac => 0,
        }
    }

    /// 供诊断报告使用的人类可读格式标签。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pcm16Le => "pcm16",
            Self::Pcm24Le => "pcm24",
            Self::Pcm32Le => "pcm32",
            Self::Float32Le => "f32",
            Self::Pcm16Be => "pcm16be",
            Self::Pcm24Be => "pcm24be",
            Self::Pcm32Be => "pcm32be",
            Self::Float32Be => "f32be",
            Self::Flac => "flac",
        }
    }
}

/// 一份 DFD 样本的磁盘定位元数据（只读共享，随 `PreparedSample` 传递）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DfdSampleDesc {
    /// 磁盘 WAV 文件路径。
    file_path: PathBuf,
    /// `data` chunk 音频负载起始字节偏移。
    data_offset: u64,
    /// `data` chunk 音频负载总字节数。
    data_bytes: u64,
    /// 样本在磁盘上的总帧数。
    total_frames: usize,
    /// 已预载到 `PreparedSample::pcm` 内存中的头部帧数。
    preload_frames: usize,
    /// 声道数（1 = 单声道，2 = 立体声）。
    channels: u16,
    /// 采样率（Hz）。
    sample_rate: u32,
    /// WAV PCM 编码格式。
    format: DfdPcmFormat,
}

impl DfdSampleDesc {
    /// 仅扫描 RIFF/WAVE 头部的 `fmt ` 与 `data` chunk，不读取音频体（O(1) 探测）。
    ///
    /// 返回 `Ok(None)` 表示文件不是受支持的 1/2 声道 PCM16/24/32/Float32 WAV（调用方可回退全量解码）。
    pub fn probe_wav(path: &Path, preload_frames: usize) -> io::Result<Option<Self>> {
        let mut file = File::open(path)?;
        let mut riff = [0u8; 12];
        if file.read_exact(&mut riff).is_err() {
            return Ok(None);
        }
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            return Ok(None);
        }

        let mut fmt_channels: Option<u16> = None;
        let mut fmt_sample_rate: Option<u32> = None;
        let mut fmt_format: Option<DfdPcmFormat> = None;
        let mut data_offset: Option<u64> = None;
        let mut data_bytes: Option<u64> = None;

        loop {
            let mut header = [0u8; 8];
            if file.read_exact(&mut header).is_err() {
                break;
            }
            let chunk_id = &header[0..4];
            let chunk_size = u64::from(u32::from_le_bytes([
                header[4], header[5], header[6], header[7],
            ]));
            let payload_pos = file.stream_position()?;

            if chunk_id == b"fmt " && chunk_size >= 16 {
                let read_len = usize::try_from(chunk_size.min(40)).unwrap_or(16);
                let mut buf = [0u8; 40];
                file.read_exact(&mut buf[..read_len])?;
                let audio_format = u16::from_le_bytes([buf[0], buf[1]]);
                let channels = u16::from_le_bytes([buf[2], buf[3]]);
                let sample_rate = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
                let bits_per_sample = u16::from_le_bytes([buf[14], buf[15]]);

                let effective_format = if audio_format == 0xFFFE && read_len >= 40 {
                    // WAVE_FORMAT_EXTENSIBLE: SubFormat 前 2 字节即基础格式码（1=PCM, 3=IEEE Float）
                    u16::from_le_bytes([buf[24], buf[25]])
                } else {
                    audio_format
                };

                let pcm_fmt = match (effective_format, bits_per_sample) {
                    (1, 16) => Some(DfdPcmFormat::Pcm16Le),
                    (1, 24) => Some(DfdPcmFormat::Pcm24Le),
                    (1, 32) => Some(DfdPcmFormat::Pcm32Le),
                    (3, 32) => Some(DfdPcmFormat::Float32Le),
                    _ => None,
                };
                if (channels == 1 || channels == 2) && sample_rate > 0 {
                    fmt_channels = Some(channels);
                    fmt_sample_rate = Some(sample_rate);
                    fmt_format = pcm_fmt;
                }
            } else if chunk_id == b"data" {
                data_offset = Some(payload_pos);
                data_bytes = Some(chunk_size);
            }

            if fmt_format.is_some() && data_offset.is_some() {
                break;
            }

            let next_pos = payload_pos
                .saturating_add(chunk_size)
                .saturating_add(chunk_size & 1);
            if file.seek(SeekFrom::Start(next_pos)).is_err() {
                break;
            }
        }

        let (Some(channels), Some(sample_rate), Some(format), Some(offset), Some(bytes)) = (
            fmt_channels,
            fmt_sample_rate,
            fmt_format,
            data_offset,
            data_bytes,
        ) else {
            return Ok(None);
        };

        let frame_bytes = u64::from(channels) * format.bytes_per_sample() as u64;
        if frame_bytes == 0 {
            return Ok(None);
        }
        let total_frames = usize::try_from(bytes / frame_bytes).unwrap_or(usize::MAX);
        let actual_preload = preload_frames.min(total_frames);

        Ok(Some(Self {
            file_path: path.to_path_buf(),
            data_offset: offset,
            data_bytes: bytes,
            total_frames,
            preload_frames: actual_preload,
            channels,
            sample_rate,
            format,
        }))
    }

    /// 仅扫描 IFF `FORM`/`AIFF` 或 `AIFC` 头部的 `COMM` 与 `SSND` chunk，不读取音频体（O(1) 探测）。
    ///
    /// 支持无压缩 PCM（`NONE` 大端 / `sowt` 小端，16/24/32-bit）及 32-bit 浮点（`fl32`/`FL32`），
    /// 声道数 1 或 2。其余压缩编码返回 `Ok(None)`，由调用方回退至全量解码路径。
    pub fn probe_aiff(path: &Path, preload_frames: usize) -> io::Result<Option<Self>> {
        let mut file = File::open(path)?;
        let mut form = [0u8; 12];
        if file.read_exact(&mut form).is_err() {
            return Ok(None);
        }
        if &form[0..4] != b"FORM" {
            return Ok(None);
        }
        let is_aifc = match &form[8..12] {
            b"AIFF" => false,
            b"AIFC" => true,
            _ => return Ok(None),
        };

        let mut comm_channels: Option<u16> = None;
        let mut comm_frames: Option<u32> = None;
        let mut comm_sample_rate: Option<u32> = None;
        let mut comm_format: Option<DfdPcmFormat> = None;
        let mut ssnd_offset: Option<u64> = None;
        let mut ssnd_bytes: Option<u64> = None;

        let mut hdr = [0u8; 8];
        while file.read_exact(&mut hdr).is_ok() {
            let id = &hdr[0..4];
            let chunk_size = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
            let chunk_start = file.stream_position()?;

            if id == b"COMM" && chunk_size >= 18 {
                let to_read = (chunk_size as usize).min(64);
                let mut buf = [0u8; 64];
                if file.read_exact(&mut buf[..to_read]).is_err() {
                    return Ok(None);
                }
                let channels = u16::from_be_bytes([buf[0], buf[1]]);
                let num_frames = u32::from_be_bytes([buf[2], buf[3], buf[4], buf[5]]);
                let sample_size = u16::from_be_bytes([buf[6], buf[7]]);
                let sample_rate = decode_ieee_extended_80(&buf[8..18]);
                if !(1..=2).contains(&channels) || sample_rate == 0 {
                    return Ok(None);
                }
                let compression = if is_aifc && to_read >= 22 {
                    &buf[18..22]
                } else {
                    b"NONE"
                };
                let format = match (compression, sample_size) {
                    (b"NONE", 16) => DfdPcmFormat::Pcm16Be,
                    (b"NONE", 24) => DfdPcmFormat::Pcm24Be,
                    (b"NONE", 32) => DfdPcmFormat::Pcm32Be,
                    (b"sowt", 16) => DfdPcmFormat::Pcm16Le,
                    (b"sowt", 24) => DfdPcmFormat::Pcm24Le,
                    (b"sowt", 32) => DfdPcmFormat::Pcm32Le,
                    (b"fl32" | b"FL32", 32) => DfdPcmFormat::Float32Be,
                    _ => return Ok(None),
                };
                comm_channels = Some(channels);
                comm_frames = Some(num_frames);
                comm_sample_rate = Some(sample_rate);
                comm_format = Some(format);
            } else if id == b"SSND" && chunk_size >= 8 {
                let mut ssnd_hdr = [0u8; 8];
                if file.read_exact(&mut ssnd_hdr).is_err() {
                    return Ok(None);
                }
                let inner_offset =
                    u32::from_be_bytes([ssnd_hdr[0], ssnd_hdr[1], ssnd_hdr[2], ssnd_hdr[3]]) as u64;
                let audio_start = chunk_start.saturating_add(8).saturating_add(inner_offset);
                let audio_bytes = chunk_size.saturating_sub(8).saturating_sub(inner_offset);
                ssnd_offset = Some(audio_start);
                ssnd_bytes = Some(audio_bytes);
                if comm_format.is_some() {
                    break;
                }
            }

            let next_pos = chunk_start.saturating_add(chunk_size + (chunk_size & 1));
            if file.seek(SeekFrom::Start(next_pos)).is_err() {
                break;
            }
        }

        let (Some(channels), Some(sample_rate), Some(format), Some(offset), Some(bytes)) = (
            comm_channels,
            comm_sample_rate,
            comm_format,
            ssnd_offset,
            ssnd_bytes,
        ) else {
            return Ok(None);
        };

        let frame_bytes = u64::from(channels) * format.bytes_per_sample() as u64;
        if frame_bytes == 0 {
            return Ok(None);
        }
        let max_by_bytes = usize::try_from(bytes / frame_bytes).unwrap_or(usize::MAX);
        let total_frames = comm_frames
            .map(|n| (n as usize).min(max_by_bytes))
            .unwrap_or(max_by_bytes);
        let actual_preload = preload_frames.min(total_frames);

        Ok(Some(Self {
            file_path: path.to_path_buf(),
            data_offset: offset,
            data_bytes: (total_frames as u64).saturating_mul(frame_bytes),
            total_frames,
            preload_frames: actual_preload,
            channels,
            sample_rate,
            format,
        }))
    }

    /// 探测无损压缩 FLAC 文件元数据（仅校验 `fLaC` 魔数与 STREAMINFO，零全量解码）。
    pub fn probe_flac(path: &Path, preload_frames: usize) -> io::Result<Option<Self>> {
        let mut magic = [0u8; 4];
        let mut file = File::open(path)?;
        if file.read_exact(&mut magic).is_err() || &magic != b"fLaC" {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(0))?;
        let mss = symphonia::core::io::MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = symphonia::core::formats::probe::Hint::new();
        hint.with_extension("flac");
        let Ok(reader) = symphonia::default::get_probe().probe(
            &hint,
            mss,
            symphonia::core::formats::FormatOptions::default(),
            symphonia::core::meta::MetadataOptions::default(),
        ) else {
            return Ok(None);
        };
        let Some(track) = reader.default_track(symphonia::core::formats::TrackType::Audio) else {
            return Ok(None);
        };
        let Some(audio) = track.codec_params.as_ref().and_then(|p| p.audio()) else {
            return Ok(None);
        };
        let sample_rate = audio.sample_rate.unwrap_or(0);
        let channels = audio
            .channels
            .as_ref()
            .map(|c| c.count() as u16)
            .unwrap_or(0);
        let total_frames = track.num_frames.unwrap_or(0) as usize;
        if sample_rate == 0 || channels == 0 || channels > 2 || total_frames == 0 {
            return Ok(None);
        }
        let actual_preload = preload_frames.min(total_frames);
        let data_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        Ok(Some(Self {
            file_path: path.to_path_buf(),
            data_offset: 0,
            data_bytes,
            total_frames,
            preload_frames: actual_preload,
            channels,
            sample_rate,
            format: DfdPcmFormat::Flac,
        }))
    }

    /// 统一探测支持磁盘流式读取的音频格式（WAV、AIFF/AIFC 与 FLAC）。
    pub fn probe_audio(path: &Path, preload_frames: usize) -> io::Result<Option<Self>> {
        if let Some(desc) = Self::probe_wav(path, preload_frames)? {
            return Ok(Some(desc));
        }
        if let Some(desc) = Self::probe_aiff(path, preload_frames)? {
            return Ok(Some(desc));
        }
        Self::probe_flac(path, preload_frames)
    }

    fn read_frames_from_flac(
        &self,
        start_frame: usize,
        out_interleaved: &mut [f32],
    ) -> io::Result<usize> {
        let ch = usize::from(self.channels.max(1));
        let max_out_frames = out_interleaved.len() / ch;
        let target_frames = max_out_frames.min(self.total_frames.saturating_sub(start_frame));
        if target_frames == 0 {
            return Ok(0);
        }
        let file = File::open(&self.file_path)?;
        let mss = symphonia::core::io::MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = symphonia::core::formats::probe::Hint::new();
        hint.with_extension("flac");
        let mut reader = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                symphonia::core::formats::FormatOptions::default(),
                symphonia::core::meta::MetadataOptions::default(),
            )
            .map_err(|e| io::Error::other(format!("FLAC DFD probe failed: {e}")))?;
        let (track_id, audio_params) = {
            let track = reader
                .default_track(symphonia::core::formats::TrackType::Audio)
                .ok_or_else(|| io::Error::other("FLAC DFD missing audio track"))?;
            let audio = track
                .codec_params
                .as_ref()
                .and_then(|p| p.audio())
                .cloned()
                .ok_or_else(|| io::Error::other("FLAC DFD missing audio codec params"))?;
            (track.id, audio)
        };
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(
                &audio_params,
                &symphonia::core::codecs::audio::AudioDecoderOptions::default(),
            )
            .map_err(|e| io::Error::other(format!("FLAC DFD decoder init failed: {e}")))?;

        let mut cur_frame = 0usize;
        if start_frame > 0
            && let Ok(seeked) = reader.seek(
                symphonia::core::formats::SeekMode::Accurate,
                symphonia::core::formats::SeekTo::Timestamp {
                    ts: symphonia::core::units::Timestamp::new(start_frame as i64),
                    track_id,
                },
            )
        {
            cur_frame = seeked.actual_ts.get().max(0) as usize;
        }

        let mut written_frames = 0usize;
        let mut pkt_buf: Vec<f32> = Vec::new();
        while written_frames < target_frames {
            let packet = match reader.next_packet() {
                Ok(Some(pkt)) => pkt,
                Ok(None) => break,
                Err(_) => break,
            };
            if packet.track_id != track_id {
                continue;
            }
            let Ok(buffer) = decoder.decode(&packet) else {
                continue;
            };
            let buf_frames = buffer.frames();
            let total_samples = buffer.samples_interleaved();
            if buf_frames == 0 || total_samples == 0 {
                continue;
            }
            if pkt_buf.len() < total_samples {
                pkt_buf.resize(total_samples, 0.0);
            }
            buffer.copy_to_slice_interleaved(&mut pkt_buf[..total_samples]);
            let buf_ch = (total_samples / buf_frames).max(1);
            let pkt_end = cur_frame.saturating_add(buf_frames);
            if pkt_end <= start_frame {
                cur_frame = pkt_end;
                continue;
            }
            let skip_in_pkt = start_frame.saturating_sub(cur_frame);
            let avail = buf_frames.saturating_sub(skip_in_pkt);
            let take = avail.min(target_frames - written_frames);
            if buf_ch == ch {
                let src_start = skip_in_pkt * ch;
                let dst_start = written_frames * ch;
                let count = take * ch;
                out_interleaved[dst_start..dst_start + count]
                    .copy_from_slice(&pkt_buf[src_start..src_start + count]);
            } else {
                for f in 0..take {
                    let src_f = (skip_in_pkt + f) * buf_ch;
                    let dst_f = (written_frames + f) * ch;
                    for c in 0..ch {
                        out_interleaved[dst_f + c] = pkt_buf[src_f + c.min(buf_ch - 1)];
                    }
                }
            }
            written_frames += take;
            cur_frame = pkt_end;
        }
        Ok(written_frames)
    }

    /// 磁盘文件路径。
    #[must_use]
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// 样本在磁盘上的总帧数。
    #[must_use]
    pub const fn total_frames(&self) -> usize {
        self.total_frames
    }

    /// 预载到内存中的头部帧数。
    #[must_use]
    pub const fn preload_frames(&self) -> usize {
        self.preload_frames
    }

    /// 声道数（1 或 2）。
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 采样率（Hz）。
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// PCM 编码格式。
    #[must_use]
    pub const fn format(&self) -> DfdPcmFormat {
        self.format
    }

    /// `data` chunk 的起始字节偏移。
    #[must_use]
    pub const fn data_offset(&self) -> u64 {
        self.data_offset
    }

    /// `data` chunk 的总字节数。
    #[must_use]
    pub const fn data_bytes(&self) -> u64 {
        self.data_bytes
    }

    /// 读取前 `preload_frames` 帧交错 PCM 到新分配的 `Vec<f32>`（仅在控制/装载线程调用）。
    pub fn read_preload_head(&self) -> io::Result<Vec<f32>> {
        let mut file = File::open(&self.file_path)?;
        let ch = usize::from(self.channels.max(1));
        let mut out = vec![0.0f32; self.preload_frames * ch];
        let mut raw_scratch = Vec::new();
        let read_frames = self.read_frames_from_file(&mut file, 0, &mut out, &mut raw_scratch)?;
        out.truncate(read_frames * ch);
        Ok(out)
    }

    /// 从已打开的 `file` 中按 `start_frame` O(1) 定位读取并解码到交错 `out_interleaved` 缓冲。
    ///
    /// 返回实际读取并解码的帧数；复用 `raw_scratch` 以避免重复堆分配。
    pub fn read_frames_from_file(
        &self,
        file: &mut File,
        start_frame: usize,
        out_interleaved: &mut [f32],
        raw_scratch: &mut Vec<u8>,
    ) -> io::Result<usize> {
        let ch = usize::from(self.channels.max(1));
        if start_frame >= self.total_frames || out_interleaved.len() < ch {
            return Ok(0);
        }
        let max_out_frames = out_interleaved.len() / ch;
        let frames_to_read = max_out_frames.min(self.total_frames - start_frame);
        if frames_to_read == 0 {
            return Ok(0);
        }

        if self.format == DfdPcmFormat::Flac {
            return self.read_frames_from_flac(start_frame, out_interleaved);
        }

        let bps = self.format.bytes_per_sample();
        let frame_bytes = ch * bps;
        let byte_offset = self
            .data_offset
            .saturating_add((start_frame as u64).saturating_mul(frame_bytes as u64));
        let byte_len = frames_to_read * frame_bytes;

        file.seek(SeekFrom::Start(byte_offset))?;
        if raw_scratch.len() < byte_len {
            raw_scratch.resize(byte_len, 0);
        }
        let raw = &mut raw_scratch[..byte_len];
        let mut total_read = 0usize;
        while total_read < byte_len {
            let n = file.read(&mut raw[total_read..])?;
            if n == 0 {
                break;
            }
            total_read += n;
        }
        let actual_frames = total_read / frame_bytes;
        let actual_samples = actual_frames * ch;
        decode_pcm_bytes(
            self.format,
            &raw[..actual_frames * frame_bytes],
            &mut out_interleaved[..actual_samples],
        );
        Ok(actual_frames)
    }
}

fn decode_pcm_bytes(format: DfdPcmFormat, raw: &[u8], out: &mut [f32]) {
    match format {
        DfdPcmFormat::Pcm16Le => {
            const SCALE: f32 = 1.0 / 32768.0;
            for (dst, chunk) in out.iter_mut().zip(raw.as_chunks::<2>().0) {
                let s = i16::from_le_bytes([chunk[0], chunk[1]]);
                *dst = f32::from(s) * SCALE;
            }
        }
        DfdPcmFormat::Pcm24Le => {
            const SCALE: f32 = 1.0 / 8_388_608.0;
            for (dst, chunk) in out.iter_mut().zip(raw.as_chunks::<3>().0) {
                let s = i32::from_le_bytes([0, chunk[0], chunk[1], chunk[2]]) >> 8;
                *dst = (s as f32) * SCALE;
            }
        }
        DfdPcmFormat::Pcm32Le => {
            const SCALE: f32 = 1.0 / 2_147_483_648.0;
            for (dst, chunk) in out.iter_mut().zip(raw.as_chunks::<4>().0) {
                let s = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                *dst = (s as f32) * SCALE;
            }
        }
        DfdPcmFormat::Float32Le => {
            for (dst, chunk) in out.iter_mut().zip(raw.as_chunks::<4>().0) {
                let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                *dst = if v.is_finite() { v } else { 0.0 };
            }
        }
        DfdPcmFormat::Pcm16Be => {
            const SCALE: f32 = 1.0 / 32768.0;
            for (dst, chunk) in out.iter_mut().zip(raw.as_chunks::<2>().0) {
                let s = i16::from_be_bytes([chunk[0], chunk[1]]);
                *dst = f32::from(s) * SCALE;
            }
        }
        DfdPcmFormat::Pcm24Be => {
            const SCALE: f32 = 1.0 / 8_388_608.0;
            for (dst, chunk) in out.iter_mut().zip(raw.as_chunks::<3>().0) {
                let s = i32::from_be_bytes([chunk[0], chunk[1], chunk[2], 0]) >> 8;
                *dst = (s as f32) * SCALE;
            }
        }
        DfdPcmFormat::Pcm32Be => {
            const SCALE: f32 = 1.0 / 2_147_483_648.0;
            for (dst, chunk) in out.iter_mut().zip(raw.as_chunks::<4>().0) {
                let s = i32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                *dst = (s as f32) * SCALE;
            }
        }
        DfdPcmFormat::Float32Be => {
            for (dst, chunk) in out.iter_mut().zip(raw.as_chunks::<4>().0) {
                let v = f32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                *dst = if v.is_finite() { v } else { 0.0 };
            }
        }
        DfdPcmFormat::Flac => {}
    }
}

/// 解码 AIFF `COMM` chunk 中的 80-bit IEEE 754 扩展精度采样率（Hz，向下/就近取整为 `u32`）。
fn decode_ieee_extended_80(bytes: &[u8]) -> u32 {
    if bytes.len() < 10 {
        return 0;
    }
    let sign = (bytes[0] & 0x80) != 0;
    if sign {
        return 0;
    }
    let exp = u16::from_be_bytes([bytes[0] & 0x7F, bytes[1]]);
    let mant = u64::from_be_bytes([
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9],
    ]);
    if exp == 0 && mant == 0 {
        return 0;
    }
    if exp == 0x7FFF {
        return 0;
    }
    let shift = i32::from(exp) - 16383 - 63;
    let val = if shift >= 0 {
        if shift >= 64 {
            return 0;
        }
        (mant as f64) * ((1u64 << shift) as f64)
    } else {
        let rshift = (-shift) as u32;
        if rshift >= 64 {
            0.0
        } else {
            (mant as f64) / ((1u64 << rshift) as f64)
        }
    };
    if !val.is_finite() || val < 1.0 || val > f64::from(u32::MAX) {
        0
    } else {
        (val + 0.5) as u32
    }
}

/// 实时声部持有的 DFD 流句柄（纯 `Copy` 轻量值，无指针、无析构）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DfdStreamHandle {
    /// 槽位下标（`u16::MAX` 表示无效/未使用）。
    pub slot: u16,
    /// 代际号（防止滞后完成的旧磁盘读污染新声部）。
    pub generation: u64,
}

impl DfdStreamHandle {
    /// 空句柄哨兵。
    pub const NONE: Self = Self {
        slot: u16::MAX,
        generation: 0,
    };

    /// 是否指向有效槽位。
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.slot != u16::MAX
    }
}

/// DFD 流式引擎运行期诊断快照。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DfdStats {
    /// 预分配流槽总数。
    pub total_slots: usize,
    /// 当前活跃占用槽数。
    pub active_slots: usize,
    /// 已完成的磁盘续读块总数。
    pub chunks_read: u64,
    /// 累计从磁盘解码的帧总数。
    pub frames_streamed: u64,
    /// 实时侧因磁盘滞后触发的欠载采样次数（输出静音 `0.0`，不阻塞）。
    pub underruns: u64,
    /// 请求队列满导致丢弃的预取/续读请求数。
    pub queue_drops: u64,
    /// 槽池满导致未能分配 DFD 流的声部数。
    pub slot_exhaustions: u64,
}

struct DfdRequest {
    slot: u16,
    generation: u64,
    sample: Arc<DfdSampleDesc>,
    start_frame: usize,
    frames: usize,
}

struct RequestCell {
    state: AtomicU8,
    payload: UnsafeCell<MaybeUninit<DfdRequest>>,
}

struct DfdRequestQueue {
    cells: Box<[RequestCell]>,
    write_pos: AtomicUsize,
    read_pos: AtomicUsize,
}

// SAFETY: `RequestCell::payload` 的读写严格受 `state` 的 `AcqRel` 状态机保护
// （`EMPTY -> WRITING -> READY -> EMPTY`），且 `DfdRequest` 为 `Send`。
unsafe impl Send for DfdRequestQueue {}
// SAFETY: `RequestCell::payload` 的读写严格受 `state` 的 `AcqRel` 状态机保护
// （`EMPTY -> WRITING -> READY -> EMPTY`），且 `DfdRequest` 为 `Send`。
unsafe impl Sync for DfdRequestQueue {}

impl DfdRequestQueue {
    fn new() -> Self {
        let cells: Vec<RequestCell> = (0..REQUEST_QUEUE_CAPACITY)
            .map(|_| RequestCell {
                state: AtomicU8::new(REQ_EMPTY),
                payload: UnsafeCell::new(MaybeUninit::uninit()),
            })
            .collect();
        Self {
            cells: cells.into_boxed_slice(),
            write_pos: AtomicUsize::new(0),
            read_pos: AtomicUsize::new(0),
        }
    }

    /// 无锁多生产者入队（实时线程可安全调用，零分配、零锁）。
    ///
    /// 先以 `read_pos` 检查容量余量，避免 `write_pos` 越圈覆写未消费槽位；
    /// 一旦 `write_pos` 推进成功，该生产者即独占此槽位并完成写入，绝不在队列中留洞。
    fn push(&self, req: DfdRequest) -> bool {
        let mut pos = self.write_pos.load(Ordering::Relaxed);
        loop {
            let read = self.read_pos.load(Ordering::Acquire);
            if pos.wrapping_sub(read) >= REQUEST_QUEUE_CAPACITY {
                return false;
            }
            let cell = &self.cells[pos & REQUEST_QUEUE_MASK];
            if cell.state.load(Ordering::Acquire) != REQ_EMPTY {
                return false;
            }
            match self.write_pos.compare_exchange_weak(
                pos,
                pos.wrapping_add(1),
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    // `pos < read + CAPACITY` 且 `pop()` 在推进 `read_pos` 前已将槽位复位为
                    // `REQ_EMPTY`（Release-Acquire 同步），此处自旋仅应对伪失败，永不留空洞。
                    while cell
                        .state
                        .compare_exchange_weak(
                            REQ_EMPTY,
                            REQ_WRITING,
                            Ordering::AcqRel,
                            Ordering::Relaxed,
                        )
                        .is_err()
                    {
                        core::hint::spin_loop();
                    }
                    // SAFETY: 我们独占了 `REQ_WRITING` 状态。
                    unsafe {
                        (*cell.payload.get()).write(req);
                    }
                    cell.state.store(REQ_READY, Ordering::Release);
                    return true;
                }
                Err(actual) => pos = actual,
            }
        }
    }

    /// 单消费者出队（仅由后台 DFD I/O 线程调用）。
    fn pop(&self) -> Option<DfdRequest> {
        let pos = self.read_pos.load(Ordering::Relaxed);
        let cell = &self.cells[pos & REQUEST_QUEUE_MASK];
        if cell.state.load(Ordering::Acquire) != REQ_READY {
            return None;
        }
        // SAFETY: `REQ_READY` 表示写入方已完成 `Release` 写入，单消费者独占读取。
        let req = unsafe { (*cell.payload.get()).assume_init_read() };
        cell.state.store(REQ_EMPTY, Ordering::Release);
        self.read_pos.store(pos.wrapping_add(1), Ordering::Release);
        Some(req)
    }
}

impl Drop for DfdRequestQueue {
    fn drop(&mut self) {
        while self.pop().is_some() {}
    }
}

struct DfdStreamSlot {
    /// 交错立体声环形缓冲（容量 `buffer_frames * 2`）。
    buf: UnsafeCell<Box<[f32]>>,
    state: AtomicU8,
    generation: AtomicU64,
    valid_start: AtomicUsize,
    valid_end: AtomicUsize,
    requested_end: AtomicUsize,
    read_cursor: AtomicUsize,
    channels: AtomicU16,
}

// SAFETY: `buf` 的写入仅由单一后台 I/O 线程执行且在推进 `valid_end (Release)` 前完成；
// 实时线程在 `valid_end (Acquire)` 覆盖的范围内只读访问，且 `generation` 保护槽复用隔离。
unsafe impl Send for DfdStreamSlot {}
// SAFETY: `buf` 的写入仅由单一后台 I/O 线程执行且在推进 `valid_end (Release)` 前完成；
// 实时线程在 `valid_end (Acquire)` 覆盖的范围内只读访问，且 `generation` 保护槽复用隔离。
unsafe impl Sync for DfdStreamSlot {}

struct DfdShared {
    slots: Box<[DfdStreamSlot]>,
    buffer_frames: usize,
    refill_chunk_frames: usize,
    low_watermark_frames: usize,
    queue: DfdRequestQueue,
    shutdown: AtomicBool,
    io_parked: AtomicBool,
    chunks_read: AtomicU64,
    frames_streamed: AtomicU64,
    underruns: AtomicU64,
    queue_drops: AtomicU64,
    slot_exhaustions: AtomicU64,
}

/// 预分配槽池 + 后台磁盘 I/O 线程的 SFZ DFD 流式读取器。
pub struct DfdStreamer {
    shared: Arc<DfdShared>,
    io_worker: Option<JoinHandle<()>>,
    io_thread: Option<Thread>,
}

impl core::fmt::Debug for DfdStreamer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DfdStreamer")
            .field("stats", &self.stats())
            .finish()
    }
}

impl DfdStreamer {
    /// 按默认参数构造 DFD 流式读取器（64 槽 × 65,536 帧双声道缓冲）。
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(
            DEFAULT_DFD_STREAM_SLOTS,
            DEFAULT_DFD_BUFFER_FRAMES,
            DEFAULT_DFD_REFILL_CHUNK_FRAMES,
            DEFAULT_DFD_LOW_WATERMARK_FRAMES,
        )
    }

    /// 按自定义槽数、环形缓冲帧数、续读块大小与低水位构造 DFD 流式读取器。
    #[must_use]
    pub fn with_config(
        slot_count: usize,
        buffer_frames: usize,
        refill_chunk_frames: usize,
        low_watermark_frames: usize,
    ) -> Self {
        let count = slot_count.clamp(1, u16::MAX as usize - 1);
        let buf_frames = buffer_frames.max(256);
        let chunk_frames = refill_chunk_frames.clamp(64, buf_frames / 2);
        let watermark = low_watermark_frames.clamp(64, buf_frames.saturating_sub(chunk_frames));

        let slots: Vec<DfdStreamSlot> = (0..count)
            .map(|_| DfdStreamSlot {
                buf: UnsafeCell::new(vec![0.0f32; buf_frames * 2].into_boxed_slice()),
                state: AtomicU8::new(SLOT_FREE),
                generation: AtomicU64::new(1),
                valid_start: AtomicUsize::new(0),
                valid_end: AtomicUsize::new(0),
                requested_end: AtomicUsize::new(0),
                read_cursor: AtomicUsize::new(0),
                channels: AtomicU16::new(1),
            })
            .collect();

        let shared = Arc::new(DfdShared {
            slots: slots.into_boxed_slice(),
            buffer_frames: buf_frames,
            refill_chunk_frames: chunk_frames,
            low_watermark_frames: watermark,
            queue: DfdRequestQueue::new(),
            shutdown: AtomicBool::new(false),
            io_parked: AtomicBool::new(false),
            chunks_read: AtomicU64::new(0),
            frames_streamed: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            queue_drops: AtomicU64::new(0),
            slot_exhaustions: AtomicU64::new(0),
        });

        let shared_clone = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("yeban-sfz-dfd-io".to_owned())
            .spawn(move || dfd_io_loop(shared_clone))
            .ok();
        let io_thread = handle.as_ref().map(|h| h.thread().clone());

        Self {
            shared,
            io_worker: handle,
            io_thread,
        }
    }

    fn shared_cell() -> &'static OnceLock<Arc<Self>> {
        static SHARED: OnceLock<Arc<DfdStreamer>> = OnceLock::new();
        &SHARED
    }

    /// 获取进程级惰性初始化的共享 DFD 流式读取器（首次使用 DFD 样本时才拉起后台 I/O 线程）。
    #[must_use]
    pub fn shared() -> &'static Arc<Self> {
        Self::shared_cell().get_or_init(|| Arc::new(Self::new()))
    }

    /// 零分配、无副作用读取全局共享 DFD 统计；若尚未初始化则返回全零统计（不拉起线程）。
    #[must_use]
    pub fn shared_stats_if_initialized() -> DfdStats {
        match Self::shared_cell().get() {
            Some(streamer) => streamer.stats(),
            None => DfdStats::default(),
        }
    }

    /// 实时线程无锁认领一个流槽并提交首块后台预取（从 `initial_start_frame` 开始）。
    pub fn claim_slot(
        &self,
        sample: &Arc<DfdSampleDesc>,
        initial_start_frame: usize,
    ) -> Option<DfdStreamHandle> {
        for (idx, slot) in self.shared.slots.iter().enumerate() {
            if slot
                .state
                .compare_exchange(SLOT_FREE, SLOT_ACTIVE, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                let generation = slot
                    .generation
                    .fetch_add(1, Ordering::AcqRel)
                    .wrapping_add(1);
                let start = initial_start_frame.min(sample.total_frames);
                slot.channels
                    .store(sample.channels.max(1), Ordering::Relaxed);
                slot.valid_start.store(start, Ordering::Relaxed);
                slot.valid_end.store(start, Ordering::Relaxed);
                slot.read_cursor.store(start, Ordering::Relaxed);
                slot.requested_end.store(start, Ordering::Release);

                let handle = DfdStreamHandle {
                    slot: idx as u16,
                    generation,
                };
                if start < sample.total_frames {
                    let prefetch = (self.shared.refill_chunk_frames * 2)
                        .min(self.shared.buffer_frames)
                        .min(sample.total_frames - start);
                    self.enqueue_refill(handle, sample, start, prefetch);
                }
                return Some(handle);
            }
        }
        self.shared.slot_exhaustions.fetch_add(1, Ordering::Relaxed);
        None
    }

    /// 实时线程无锁释放流槽（递增代际，使在途磁盘读自动失效）。
    pub fn release_slot(&self, handle: DfdStreamHandle) {
        if !handle.is_valid() {
            return;
        }
        let Some(slot) = self.shared.slots.get(usize::from(handle.slot)) else {
            return;
        };
        if slot.generation.load(Ordering::Acquire) == handle.generation {
            slot.generation.fetch_add(1, Ordering::AcqRel);
            slot.state.store(SLOT_FREE, Ordering::Release);
        }
    }

    /// 实时线程无锁读取第 `frame` 帧、第 `channel` 声道的采样值。
    ///
    /// 若已缓冲余量低于低水位，自动无锁投递下一块后台续读请求；
    /// 若磁盘尚未读到该帧，立即返回 `None` 并递增欠载计数（绝不阻塞）。
    pub fn read_frame(
        &self,
        handle: DfdStreamHandle,
        sample: &Arc<DfdSampleDesc>,
        frame: usize,
        channel: usize,
    ) -> Option<f32> {
        if !handle.is_valid() {
            return None;
        }
        let slot = self.shared.slots.get(usize::from(handle.slot))?;
        if slot.generation.load(Ordering::Acquire) != handle.generation {
            return None;
        }

        let prev_cursor = slot.read_cursor.swap(frame, Ordering::AcqRel);
        let is_reverse = frame < prev_cursor && prev_cursor.saturating_sub(frame) <= 32;
        let valid_end = slot.valid_end.load(Ordering::Acquire);
        let valid_start = slot.valid_start.load(Ordering::Acquire);

        // 正向播放余量不足低水位时触发后台续读
        if !is_reverse {
            let requested_end = slot.requested_end.load(Ordering::Acquire);
            if requested_end < sample.total_frames
                && requested_end.saturating_sub(frame) < self.shared.low_watermark_frames
            {
                let free_space = self
                    .shared
                    .buffer_frames
                    .saturating_sub(requested_end.saturating_sub(frame));
                let chunk = self
                    .shared
                    .refill_chunk_frames
                    .min(free_space)
                    .min(sample.total_frames - requested_end);
                if chunk > 0 {
                    self.enqueue_refill(handle, sample, requested_end, chunk);
                }
            }
        }

        if frame < valid_start || frame >= valid_end {
            if frame < sample.total_frames {
                if is_reverse {
                    // 反向播放越过窗口下界：向前预取一整块 `[seek_start, frame + 1)`
                    let seek_start = frame
                        .saturating_add(1)
                        .saturating_sub(self.shared.refill_chunk_frames);
                    let chunk = frame.saturating_add(1).saturating_sub(seek_start);
                    slot.valid_start.store(seek_start, Ordering::Release);
                    slot.valid_end.store(seek_start, Ordering::Release);
                    slot.requested_end.store(seek_start, Ordering::Release);
                    if chunk > 0 {
                        self.enqueue_refill(handle, sample, seek_start, chunk);
                    }
                } else {
                    // 循环回绕或大跨度跳转：从目标帧起重新预取正向窗口
                    slot.valid_start.store(frame, Ordering::Release);
                    slot.valid_end.store(frame, Ordering::Release);
                    slot.requested_end.store(frame, Ordering::Release);
                    let chunk = self
                        .shared
                        .refill_chunk_frames
                        .min(sample.total_frames - frame);
                    if chunk > 0 {
                        self.enqueue_refill(handle, sample, frame, chunk);
                    }
                }
            }
            self.shared.underruns.fetch_add(1, Ordering::Relaxed);
            return None;
        }

        let ch = usize::from(slot.channels.load(Ordering::Relaxed).max(1));
        let ring_idx = (frame % self.shared.buffer_frames) * ch + channel.min(ch - 1);
        // SAFETY: `frame` 位于 `[valid_start, valid_end)` 内，后台线程在推进 `valid_end` 前已完成写入，
        // 且不会覆盖仍在 `read_cursor` 后的有效帧。
        let value = unsafe { (*slot.buf.get())[ring_idx] };
        Some(value)
    }

    /// 供测试与离线验证使用：等待槽位至少缓冲至 `target_frame`（超时返回 `false`）。
    pub fn wait_until_buffered(
        &self,
        handle: DfdStreamHandle,
        target_frame: usize,
        timeout: Duration,
    ) -> bool {
        if !handle.is_valid() {
            return false;
        }
        let Some(slot) = self.shared.slots.get(usize::from(handle.slot)) else {
            return false;
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if slot.generation.load(Ordering::Acquire) != handle.generation {
                return false;
            }
            if slot.valid_end.load(Ordering::Acquire) >= target_frame {
                return true;
            }
            thread::sleep(Duration::from_millis(1));
        }
        slot.valid_end.load(Ordering::Acquire) >= target_frame
    }

    /// 返回当前 DFD 诊断统计快照（零分配、无锁）。
    #[must_use]
    pub fn stats(&self) -> DfdStats {
        let active_slots = self
            .shared
            .slots
            .iter()
            .filter(|s| s.state.load(Ordering::Relaxed) == SLOT_ACTIVE)
            .count();
        DfdStats {
            total_slots: self.shared.slots.len(),
            active_slots,
            chunks_read: self.shared.chunks_read.load(Ordering::Relaxed),
            frames_streamed: self.shared.frames_streamed.load(Ordering::Relaxed),
            underruns: self.shared.underruns.load(Ordering::Relaxed),
            queue_drops: self.shared.queue_drops.load(Ordering::Relaxed),
            slot_exhaustions: self.shared.slot_exhaustions.load(Ordering::Relaxed),
        }
    }

    fn enqueue_refill(
        &self,
        handle: DfdStreamHandle,
        sample: &Arc<DfdSampleDesc>,
        start_frame: usize,
        frames: usize,
    ) {
        let Some(slot) = self.shared.slots.get(usize::from(handle.slot)) else {
            return;
        };
        let next_end = start_frame.saturating_add(frames).min(sample.total_frames);
        if slot
            .requested_end
            .compare_exchange(start_frame, next_end, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }

        let req = DfdRequest {
            slot: handle.slot,
            generation: handle.generation,
            sample: Arc::clone(sample),
            start_frame,
            frames: next_end.saturating_sub(start_frame),
        };
        if self.shared.queue.push(req) {
            if self.shared.io_parked.swap(false, Ordering::SeqCst)
                && let Some(ref t) = self.io_thread
            {
                t.unpark();
            }
        } else {
            // 队列满则回滚 requested_end，下次读取可重试
            let _ = slot.requested_end.compare_exchange(
                next_end,
                start_frame,
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
            self.shared.queue_drops.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Default for DfdStreamer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DfdStreamer {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        if let Some(ref t) = self.io_thread {
            self.shared.io_parked.store(false, Ordering::SeqCst);
            t.unpark();
        }
        if let Some(handle) = self.io_worker.take() {
            let _ = handle.join();
        }
    }
}

struct FileLruCache {
    entries: Vec<(PathBuf, File)>,
}

impl FileLruCache {
    fn new() -> Self {
        Self {
            entries: Vec::with_capacity(FILE_CACHE_CAPACITY),
        }
    }

    fn get_or_open(&mut self, path: &Path) -> io::Result<&mut File> {
        if let Some(pos) = self.entries.iter().position(|(p, _)| p == path) {
            if pos != 0 {
                let entry = self.entries.remove(pos);
                self.entries.insert(0, entry);
            }
            return Ok(&mut self.entries[0].1);
        }
        let file = File::open(path)?;
        if self.entries.len() >= FILE_CACHE_CAPACITY {
            self.entries.pop();
        }
        self.entries.insert(0, (path.to_path_buf(), file));
        Ok(&mut self.entries[0].1)
    }
}

struct FlacStreamEntry {
    key: (PathBuf, u16),
    reader: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    track_id: u32,
    channels: usize,
    cur_frame: usize,
    pkt_buf: Vec<f32>,
    leftover: Vec<f32>,
    leftover_start_frame: usize,
    leftover_pos: usize,
    leftover_frames: usize,
}

impl FlacStreamEntry {
    fn open(path: &Path, slot: u16, target_channels: usize) -> io::Result<Self> {
        let file = File::open(path)?;
        let mss = symphonia::core::io::MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = symphonia::core::formats::probe::Hint::new();
        hint.with_extension("flac");
        let reader = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                symphonia::core::formats::FormatOptions::default(),
                symphonia::core::meta::MetadataOptions::default(),
            )
            .map_err(|e| io::Error::other(format!("FLAC DFD probe failed: {e}")))?;
        let (track_id, audio_params) = {
            let track = reader
                .default_track(symphonia::core::formats::TrackType::Audio)
                .ok_or_else(|| io::Error::other("FLAC DFD missing audio track"))?;
            let audio = track
                .codec_params
                .as_ref()
                .and_then(|p| p.audio())
                .cloned()
                .ok_or_else(|| io::Error::other("FLAC DFD missing audio codec params"))?;
            (track.id, audio)
        };
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(
                &audio_params,
                &symphonia::core::codecs::audio::AudioDecoderOptions::default(),
            )
            .map_err(|e| io::Error::other(format!("FLAC DFD decoder init failed: {e}")))?;
        Ok(Self {
            key: (path.to_path_buf(), slot),
            reader,
            decoder,
            track_id,
            channels: target_channels.max(1),
            cur_frame: 0,
            pkt_buf: Vec::new(),
            leftover: Vec::new(),
            leftover_start_frame: 0,
            leftover_pos: 0,
            leftover_frames: 0,
        })
    }

    fn read_frames(
        &mut self,
        start_frame: usize,
        total_frames: usize,
        out_interleaved: &mut [f32],
    ) -> io::Result<usize> {
        let ch = self.channels;
        let max_out_frames = out_interleaved.len() / ch;
        let target_frames = max_out_frames.min(total_frames.saturating_sub(start_frame));
        if target_frames == 0 {
            return Ok(0);
        }
        let mut written_frames = 0usize;

        // First drain cached leftover packet if it covers `start_frame`.
        let leftover_end = self
            .leftover_start_frame
            .saturating_add(self.leftover_frames);
        if self.leftover_frames > self.leftover_pos
            && start_frame >= self.leftover_start_frame.saturating_add(self.leftover_pos)
            && start_frame < leftover_end
        {
            let skip = start_frame - self.leftover_start_frame;
            let take = (leftover_end - start_frame).min(target_frames);
            out_interleaved[..take * ch]
                .copy_from_slice(&self.leftover[skip * ch..(skip + take) * ch]);
            self.leftover_pos = skip + take;
            written_frames += take;
            if written_frames >= target_frames {
                return Ok(written_frames);
            }
        }

        let need_frame = start_frame + written_frames;
        let has_valid_stream_pos =
            need_frame >= self.cur_frame && need_frame <= self.cur_frame + 16384;
        if !has_valid_stream_pos || need_frame < self.cur_frame {
            self.leftover_pos = 0;
            self.leftover_frames = 0;
            if need_frame == 0 {
                self.decoder.reset();
                let _ = self.reader.seek(
                    symphonia::core::formats::SeekMode::Accurate,
                    symphonia::core::formats::SeekTo::Timestamp {
                        ts: symphonia::core::units::Timestamp::new(0),
                        track_id: self.track_id,
                    },
                );
                self.cur_frame = 0;
            } else if let Ok(seeked) = self.reader.seek(
                symphonia::core::formats::SeekMode::Accurate,
                symphonia::core::formats::SeekTo::Timestamp {
                    ts: symphonia::core::units::Timestamp::new(need_frame as i64),
                    track_id: self.track_id,
                },
            ) {
                self.decoder.reset();
                self.cur_frame = seeked.actual_ts.get().max(0) as usize;
            }
        }

        while written_frames < target_frames {
            let packet = match self.reader.next_packet() {
                Ok(Some(pkt)) => pkt,
                Ok(None) | Err(_) => break,
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let Ok(buffer) = self.decoder.decode(&packet) else {
                continue;
            };
            let buf_frames = buffer.frames();
            let total_samples = buffer.samples_interleaved();
            if buf_frames == 0 || total_samples == 0 {
                continue;
            }
            if self.pkt_buf.len() < total_samples {
                self.pkt_buf.resize(total_samples, 0.0);
            }
            buffer.copy_to_slice_interleaved(&mut self.pkt_buf[..total_samples]);
            let buf_ch = (total_samples / buf_frames).max(1);
            let pkt_start = self.cur_frame;
            let pkt_end = pkt_start.saturating_add(buf_frames);
            self.cur_frame = pkt_end;

            let cur_target = start_frame + written_frames;
            if pkt_end <= cur_target {
                continue;
            }
            let skip_in_pkt = cur_target.saturating_sub(pkt_start);
            let avail = buf_frames.saturating_sub(skip_in_pkt);
            let take = avail.min(target_frames - written_frames);
            let dst_start = written_frames * ch;
            if buf_ch == ch {
                let src_start = skip_in_pkt * ch;
                let count = take * ch;
                out_interleaved[dst_start..dst_start + count]
                    .copy_from_slice(&self.pkt_buf[src_start..src_start + count]);
            } else {
                for f in 0..take {
                    let src_f = (skip_in_pkt + f) * buf_ch;
                    let dst_f = dst_start + f * ch;
                    for c in 0..ch {
                        out_interleaved[dst_f + c] = self.pkt_buf[src_f + c.min(buf_ch - 1)];
                    }
                }
            }
            written_frames += take;

            // Preserve remainder of this decoded FLAC frame for the very next sequential refill.
            let rem_start = skip_in_pkt + take;
            let rem_frames = buf_frames.saturating_sub(rem_start);
            if rem_frames > 0 {
                self.leftover.resize(rem_frames * ch, 0.0);
                if buf_ch == ch {
                    self.leftover.copy_from_slice(
                        &self.pkt_buf[rem_start * ch..(rem_start + rem_frames) * ch],
                    );
                } else {
                    for f in 0..rem_frames {
                        let src_f = (rem_start + f) * buf_ch;
                        let dst_f = f * ch;
                        for c in 0..ch {
                            self.leftover[dst_f + c] = self.pkt_buf[src_f + c.min(buf_ch - 1)];
                        }
                    }
                }
                self.leftover_start_frame = pkt_start + rem_start;
                self.leftover_pos = 0;
                self.leftover_frames = rem_frames;
            } else {
                self.leftover_pos = 0;
                self.leftover_frames = 0;
            }
        }
        Ok(written_frames)
    }
}

struct FlacDecoderLruCache {
    entries: Vec<FlacStreamEntry>,
}

impl FlacDecoderLruCache {
    const CAPACITY: usize = 16;

    fn new() -> Self {
        Self {
            entries: Vec::with_capacity(Self::CAPACITY),
        }
    }

    fn get_or_open(
        &mut self,
        path: &Path,
        slot: u16,
        channels: usize,
    ) -> io::Result<&mut FlacStreamEntry> {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.key.1 == slot && e.key.0 == path)
        {
            if pos != 0 {
                let entry = self.entries.remove(pos);
                self.entries.insert(0, entry);
            }
            return Ok(&mut self.entries[0]);
        }
        let entry = FlacStreamEntry::open(path, slot, channels)?;
        if self.entries.len() >= Self::CAPACITY {
            self.entries.pop();
        }
        self.entries.insert(0, entry);
        Ok(&mut self.entries[0])
    }
}

fn dfd_io_loop(shared: Arc<DfdShared>) {
    let mut file_cache = FileLruCache::new();
    let mut flac_cache = FlacDecoderLruCache::new();
    let max_chunk_samples = shared.buffer_frames * 2;
    let mut pcm_scratch = vec![0.0f32; max_chunk_samples];
    let mut raw_scratch = Vec::with_capacity(shared.refill_chunk_frames * 2 * 4);

    loop {
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }

        let Some(req) = shared.queue.pop() else {
            shared.io_parked.store(true, Ordering::SeqCst);
            if !shared.shutdown.load(Ordering::SeqCst) {
                // 双检：防止在置位 io_parked 前刚入队的请求被遗漏
                if let Some(pending) = shared.queue.pop() {
                    shared.io_parked.store(false, Ordering::SeqCst);
                    process_dfd_request(
                        &shared,
                        &mut file_cache,
                        &mut flac_cache,
                        &mut pcm_scratch,
                        &mut raw_scratch,
                        pending,
                    );
                    continue;
                }
                thread::park();
            }
            shared.io_parked.store(false, Ordering::SeqCst);
            continue;
        };

        process_dfd_request(
            &shared,
            &mut file_cache,
            &mut flac_cache,
            &mut pcm_scratch,
            &mut raw_scratch,
            req,
        );
    }
}

fn process_dfd_request(
    shared: &DfdShared,
    file_cache: &mut FileLruCache,
    flac_cache: &mut FlacDecoderLruCache,
    pcm_scratch: &mut [f32],
    raw_scratch: &mut Vec<u8>,
    req: DfdRequest,
) {
    let Some(slot) = shared.slots.get(usize::from(req.slot)) else {
        return;
    };
    if slot.generation.load(Ordering::Acquire) != req.generation {
        return;
    }

    let ch = usize::from(req.sample.channels.max(1));
    let frames_wanted = req.frames.min(shared.buffer_frames);
    let sample_count = frames_wanted * ch;
    if sample_count == 0 || sample_count > pcm_scratch.len() {
        return;
    }

    let Ok(frames_read) = (if req.sample.format == DfdPcmFormat::Flac {
        let Ok(entry) = flac_cache.get_or_open(&req.sample.file_path, req.slot, ch) else {
            return;
        };
        entry.read_frames(
            req.start_frame,
            req.sample.total_frames,
            &mut pcm_scratch[..sample_count],
        )
    } else {
        let Ok(file) = file_cache.get_or_open(&req.sample.file_path) else {
            return;
        };
        req.sample.read_frames_from_file(
            file,
            req.start_frame,
            &mut pcm_scratch[..sample_count],
            raw_scratch,
        )
    }) else {
        return;
    };
    if frames_read == 0 {
        return;
    }

    // 写入前再次检查代际，若声部已释放/被窃取则丢弃本次读盘
    if slot.generation.load(Ordering::Acquire) != req.generation {
        return;
    }

    let new_end = req.start_frame.saturating_add(frames_read);
    let min_valid_start = new_end.saturating_sub(shared.buffer_frames);
    let cur_valid_start = slot.valid_start.load(Ordering::Acquire);
    if min_valid_start > cur_valid_start {
        slot.valid_start.store(min_valid_start, Ordering::Release);
    }

    // 按环形下标写入槽内缓冲
    let buf_frames = shared.buffer_frames;
    let first_ring_frame = req.start_frame % buf_frames;
    let first_part = frames_read.min(buf_frames - first_ring_frame);
    let second_part = frames_read - first_part;

    // SAFETY: 单一 I/O 线程独占写入槽内尚未发布的环形区间；`valid_start` 已先推进以避免覆写读头。
    unsafe {
        let dst = &mut *slot.buf.get();
        let dst_off = first_ring_frame * ch;
        let first_samples = first_part * ch;
        dst[dst_off..dst_off + first_samples].copy_from_slice(&pcm_scratch[..first_samples]);
        if second_part > 0 {
            let second_samples = second_part * ch;
            dst[..second_samples]
                .copy_from_slice(&pcm_scratch[first_samples..first_samples + second_samples]);
        }
    }

    // 发布新的有效尾边界
    if slot.generation.load(Ordering::Acquire) == req.generation {
        slot.valid_end.store(new_end, Ordering::Release);
        shared.chunks_read.fetch_add(1, Ordering::Relaxed);
        shared
            .frames_streamed
            .fetch_add(frames_read as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_test_wav_pcm16(
        path: &Path,
        sample_rate: u32,
        channels: u16,
        frames: usize,
    ) -> Vec<f32> {
        let mut expected = Vec::with_capacity(frames * usize::from(channels));
        let mut pcm_bytes = Vec::with_capacity(frames * usize::from(channels) * 2);
        for f in 0..frames {
            for c in 0..usize::from(channels) {
                let raw_i16 = (((f as i32 * 37 + c as i32 * 1000) % 60000) - 30000) as i16;
                pcm_bytes.extend_from_slice(&raw_i16.to_le_bytes());
                expected.push(f32::from(raw_i16) / 32768.0);
            }
        }
        let data_size = pcm_bytes.len() as u32;
        let riff_size = 36u32 + data_size;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block_align = channels * 2;

        let mut file = File::create(path).unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&riff_size.to_le_bytes()).unwrap();
        file.write_all(b"WAVE").unwrap();
        file.write_all(b"fmt ").unwrap();
        file.write_all(&16u32.to_le_bytes()).unwrap();
        file.write_all(&1u16.to_le_bytes()).unwrap();
        file.write_all(&channels.to_le_bytes()).unwrap();
        file.write_all(&sample_rate.to_le_bytes()).unwrap();
        file.write_all(&byte_rate.to_le_bytes()).unwrap();
        file.write_all(&block_align.to_le_bytes()).unwrap();
        file.write_all(&16u16.to_le_bytes()).unwrap();
        file.write_all(b"data").unwrap();
        file.write_all(&data_size.to_le_bytes()).unwrap();
        file.write_all(&pcm_bytes).unwrap();
        expected
    }

    #[test]
    fn dfd_streams_stereo_wav_bit_identically_past_preload_head() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("yeban_dfd_test_{}.wav", std::process::id()));
        let total_frames = 12_000;
        let preload_frames = 2_048;
        let expected = write_test_wav_pcm16(&path, 48_000, 2, total_frames);

        let desc = Arc::new(
            DfdSampleDesc::probe_wav(&path, preload_frames)
                .unwrap()
                .expect("valid PCM16 stereo wav"),
        );
        assert_eq!(desc.total_frames(), total_frames);
        assert_eq!(desc.preload_frames(), preload_frames);
        assert_eq!(desc.channels(), 2);
        assert_eq!(desc.sample_rate(), 48_000);
        assert_eq!(desc.format(), DfdPcmFormat::Pcm16Le);

        let head = desc.read_preload_head().unwrap();
        assert_eq!(head.len(), preload_frames * 2);
        assert_eq!(&head[..], &expected[..preload_frames * 2]);

        let streamer = DfdStreamer::with_config(4, 4096, 1024, 1536);
        let handle = streamer
            .claim_slot(&desc, preload_frames)
            .expect("claim dfd slot");
        assert!(streamer.wait_until_buffered(
            handle,
            preload_frames + 1024,
            Duration::from_secs(2)
        ));

        // 逐帧流式读取完整剩余区段，逐位比对期望 PCM
        for frame in preload_frames..total_frames {
            assert!(
                streamer.wait_until_buffered(handle, frame + 1, Duration::from_secs(2)),
                "frame {frame} timed out"
            );
            let l = streamer
                .read_frame(handle, &desc, frame, 0)
                .expect("left sample");
            let r = streamer
                .read_frame(handle, &desc, frame, 1)
                .expect("right sample");
            assert_eq!(
                l.to_bits(),
                expected[frame * 2].to_bits(),
                "L mismatch at {frame}"
            );
            assert_eq!(
                r.to_bits(),
                expected[frame * 2 + 1].to_bits(),
                "R mismatch at {frame}"
            );
        }

        let stats = streamer.stats();
        assert_eq!(stats.underruns, 0);
        assert!(stats.chunks_read >= 2);
        assert_eq!(
            stats.frames_streamed,
            (total_frames - preload_frames) as u64
        );

        streamer.release_slot(handle);
        assert_eq!(streamer.stats().active_slots, 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dfd_request_queue_mpsc_never_leaves_holes_under_contention() {
        use std::sync::Arc;
        use std::thread;

        let queue = Arc::new(DfdRequestQueue::new());
        let producers = 4usize;
        let per_producer = 512usize;
        let expected_total = producers * per_producer;

        let consumer_q = Arc::clone(&queue);
        let consumer = thread::spawn(move || {
            let mut got = 0usize;
            while got < expected_total {
                if consumer_q.pop().is_some() {
                    got += 1;
                } else {
                    thread::yield_now();
                }
            }
            got
        });

        let sample = Arc::new(DfdSampleDesc {
            file_path: PathBuf::from("dummy.wav"),
            data_offset: 44,
            data_bytes: 0,
            total_frames: 4096,
            preload_frames: 1024,
            channels: 2,
            sample_rate: 48_000,
            format: DfdPcmFormat::Float32Le,
        });
        let mut handles = Vec::with_capacity(producers);
        for p in 0..producers {
            let q = Arc::clone(&queue);
            let sample_clone = Arc::clone(&sample);
            handles.push(thread::spawn(move || {
                for i in 0..per_producer {
                    while !q.push(DfdRequest {
                        slot: ((p * per_producer + i) % 64) as u16,
                        generation: 1,
                        sample: Arc::clone(&sample_clone),
                        start_frame: i,
                        frames: 256,
                    }) {
                        thread::yield_now();
                    }
                }
            }));
        }
        for h in handles {
            h.join().expect("producer thread");
        }
        let consumed = consumer.join().expect("consumer thread");
        assert_eq!(consumed, expected_total);
        assert!(queue.pop().is_none());
    }
}
