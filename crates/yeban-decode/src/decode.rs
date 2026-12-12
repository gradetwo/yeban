//! symphonia 解码前端：把任意支持的输入变成 [`DecodedAsset`]。

use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::{MetadataOptions, StandardTag, Tag};

use crate::asset::{DecodeFacts, DecodeTags, DecodedAsset, PcmFormat};
use crate::duration;
use crate::error::{DecodeError, DecodeResult};
use crate::limits::{self, LimitViolation, PcmBudget};

/// 一次解码的预算与严格度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeOptions {
    /// 全部资源上限（输入字节 / PCM 字节 / 声道数 / 采样率 / 时长）。
    pub budget: PcmBudget,
    /// 声明帧数与解出帧数允许的**基线**差。默认
    pub duration_tolerance_frames: u64,
    /// 是否把声明/解出的不一致当成**错误**（而不是只记进元数据）。
    pub verify_declared_duration: bool,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self {
            budget: PcmBudget::default(),
            duration_tolerance_frames: limits::DURATION_TOLERANCE_FRAMES,
            verify_declared_duration: true,
        }
    }
}

/// 解码磁盘上的文件。
pub fn decode_path(path: &Path, options: &DecodeOptions) -> DecodeResult<DecodedAsset> {
    let len = std::fs::metadata(path)?.len();
    limits::check_input_len(len, &options.budget)?;
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && (ext.eq_ignore_ascii_case("aif")
            || ext.eq_ignore_ascii_case("aiff")
            || ext.eq_ignore_ascii_case("aifc"))
    {
        let bytes = std::fs::read(path)?;
        return crate::aiff::decode_aiff_bytes(&bytes, options);
    }
    let file = File::open(path)?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    decode_source(Box::new(file), &hint, options)
}

/// 只读**容器/编解码文件头**的探针（不解码任何帧）。
pub fn probe_path(path: &Path) -> DecodeResult<MediaProbe> {
    let len = std::fs::metadata(path)?.len();
    let defaults = PcmBudget::default();
    limits::check_input_len(len, &defaults)?;
    // AIFF/AIFC 走自研解码腿（symphonia aiff feature 刻意不启用），探针
    // 须同口径分派，否则可解码的 AIFF 会被误判不支持。按魔数判定，
    // .aif/.aiff/.aifc 后缀与误命名文件一并覆盖。
    {
        let mut magic = [0_u8; 12];
        let read = File::open(path)?.read(&mut magic)?;
        if crate::aiff::is_aiff_bytes(&magic[..read]) {
            let bytes = std::fs::read(path)?;
            let probe = crate::aiff::probe_aiff_bytes(&bytes)?;
            if probe.channels > 2 {
                return Err(DecodeError::TooManyStreamChannels {
                    channels: probe.channels,
                    limit: 2,
                });
            }
            return Ok(probe);
        }
    }
    let options = DecodeOptions {
        budget: PcmBudget {
            max_pcm_bytes: u64::MAX,
            max_duration_secs: u64::MAX,
            ..defaults
        },
        ..DecodeOptions::default()
    };
    let file = File::open(path)?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let decoder = StreamingDecoder::open_source(Box::new(file), &hint, &options)?;
    if let Some(channels) = decoder.header_channels
        && channels > 2
    {
        return Err(DecodeError::TooManyStreamChannels { channels, limit: 2 });
    }
    let channels = decoder
        .header_channels
        .ok_or(DecodeError::MissingCodecParameters)?;
    Ok(MediaProbe {
        channels,
        sample_rate: decoder.sample_rate,
        declared_frames: decoder.declared_frames,
    })
}

/// [`probe_path`] 的文件头读数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaProbe {
    /// 文件头声明的声道数。
    pub channels: u16,
    /// 文件头声明的采样率（Hz）。
    pub sample_rate: u32,
    /// 文件头声明的总帧数（未知 ⇒ `None`）。
    pub declared_frames: Option<u64>,
}

/// 一份样本的**单声道（声道 0）**读数，SFZ 的样本口径。
#[derive(Debug, Clone, PartialEq)]
pub struct MonoSample {
    /// 声道 0 的样本（线性幅度，已按解码器的归一化口径）。
    pub pcm: Vec<f32>,
    /// 文件**自身**的采样率（Hz）；⛔ 不重采样。
    pub sample_hz: u32,
    /// 文件声道数（折单声道**之前**的读数；0 声道的布局在解码闸门处已被拒）。
    pub channels: u16,
}

impl MonoSample {
    /// 折单声道之后的帧数（= `pcm.len()`）。
    #[must_use]
    pub fn frames(&self) -> u64 {
        u64::try_from(self.pcm.len()).unwrap_or(u64::MAX)
    }

    /// 与 WAV 腿**逐字同形**的如实描述：`file(<path> frames=<折后帧数> rate=<文件采样率>)`。
    #[must_use]
    pub fn describe(&self, path: &Path) -> String {
        format!(
            "file({} frames={} rate={})",
            path.display(),
            self.pcm.len(),
            self.sample_hz
        )
    }
}

/// 解码任意受支持的容器，并**折成声道 0**（SFZ 样本的唯一解码口径）。
pub fn decode_mono_channel0(path: &Path, options: &DecodeOptions) -> DecodeResult<MonoSample> {
    let asset = decode_path(path, options)?;
    let channels = asset.channels().max(1);
    let stride = usize::from(channels);
    let pcm: Vec<f32> = asset.samples().iter().step_by(stride).copied().collect();
    Ok(MonoSample {
        pcm,
        sample_hz: asset.sample_rate(),
        channels,
    })
}

/// 解码内存里的一段字节（不复制输入，借用即可）。
pub fn decode_bytes(bytes: &[u8], options: &DecodeOptions) -> DecodeResult<DecodedAsset> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    limits::check_input_len(len, &options.budget)?;
    if crate::aiff::is_aiff_bytes(bytes) {
        return crate::aiff::decode_aiff_bytes(bytes, options);
    }
    decode_source(Box::new(Cursor::new(bytes)), &Hint::new(), options)
}

/// 解码任意 `Read + Seek` 输入。
pub fn decode_reader<R>(reader: R, options: &DecodeOptions) -> DecodeResult<DecodedAsset>
where
    R: Read + Seek + Send + Sync,
{
    let source = MeasuredSource::new(reader)?;
    if let Some(len) = source.byte_len() {
        limits::check_input_len(len, &options.budget)?;
    }
    decode_source(Box::new(source), &Hint::new(), options)
}

/// 从已 probe 的 `FormatReader` 读取标题/艺术家标准标签。
fn read_decode_tags(reader: &mut dyn FormatReader, track_id: u32) -> DecodeTags {
    let mut tags = DecodeTags::default();
    let mut metadata = reader.metadata();
    let Some(revision) = metadata.skip_to_latest() else {
        return tags;
    };
    apply_standard_tags(&mut tags, &revision.media.tags);
    for track in &revision.per_track {
        if track.track_id == u64::from(track_id) {
            apply_standard_tags(&mut tags, &track.metadata.tags);
        }
    }
    tags
}

fn apply_standard_tags(tags: &mut DecodeTags, source: &[Tag]) {
    for tag in source {
        let Some(standard) = &tag.std else {
            continue;
        };
        match standard {
            StandardTag::TrackTitle(value) if tags.title.is_none() => {
                let value = value.to_string();
                if !value.is_empty() {
                    tags.title = Some(value);
                }
            }
            StandardTag::Artist(value) if tags.artist.is_none() => {
                let value = value.to_string();
                if !value.is_empty() {
                    tags.artist = Some(value);
                }
            }
            _ => {}
        }
    }
}

/// 读 RIFF/WAVE 的 `smpl` 第一个 loop 与 `LIST/INFO` 标题/艺术家。
fn read_riff_metadata(source: &mut dyn MediaSource) -> DecodeTags {
    #[allow(clippy::seek_from_current)]
    let Ok(start) = source.seek(SeekFrom::Current(0)) else {
        return DecodeTags::default();
    };
    let outcome = (|| {
        source.seek(SeekFrom::Start(start)).ok()?;
        let mut riff = [0u8; 12];
        source.read_exact(&mut riff).ok()?;
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            return None;
        }
        let mut tags = DecodeTags::default();
        for _ in 0..RIFF_PRECHECK_MAX_CHUNKS {
            let mut header = [0u8; 8];
            let Ok(()) = source.read_exact(&mut header) else {
                break;
            };
            let size = u64::from(u32::from_le_bytes([
                header[4], header[5], header[6], header[7],
            ]));
            let tag = &header[0..4];
            if tag == b"smpl" {
                let take = usize::try_from(size.min(1024)).ok()?;
                let mut payload = vec![0u8; take];
                source.read_exact(&mut payload).ok()?;
                if let Some((start, end)) = parse_smpl_loop(&payload) {
                    tags.loop_start_frames = Some(start);
                    tags.loop_end_frames = Some(end);
                }
                let remaining = size.saturating_sub(u64::try_from(take).ok()?);
                let skip = remaining.saturating_add(size & 1);
                source
                    .seek(SeekFrom::Current(i64::try_from(skip).ok()?))
                    .ok()?;
            } else if tag == b"LIST" {
                let take = usize::try_from(size.min(4096)).ok()?;
                let mut payload = vec![0u8; take];
                source.read_exact(&mut payload).ok()?;
                parse_riff_info_tags(&payload, &mut tags);
                let remaining = size.saturating_sub(u64::try_from(take).ok()?);
                let skip = remaining.saturating_add(size & 1);
                source
                    .seek(SeekFrom::Current(i64::try_from(skip).ok()?))
                    .ok()?;
            } else {
                let skip = size.saturating_add(size & 1);
                source
                    .seek(SeekFrom::Current(i64::try_from(skip).ok()?))
                    .ok()?;
            }
        }
        Some(tags)
    })();
    source.seek(SeekFrom::Start(start)).ok();
    outcome.unwrap_or_default()
}

/// `LIST/INFO` 块 payload → 标题/艺术家（只补空缺，不覆盖已有标准标签）。
fn parse_riff_info_tags(payload: &[u8], tags: &mut DecodeTags) {
    if payload.len() < 4 || &payload[0..4] != b"INFO" {
        return;
    }
    let mut offset = 4usize;
    while offset + 8 <= payload.len() {
        let size = usize::try_from(u32::from_le_bytes([
            payload[offset + 4],
            payload[offset + 5],
            payload[offset + 6],
            payload[offset + 7],
        ]))
        .unwrap_or(usize::MAX);
        let body = offset + 8;
        let Some(value) = payload.get(body..body.saturating_add(size)) else {
            return;
        };
        let text = String::from_utf8_lossy(value);
        let text = text.trim_end_matches('\0');
        let tag = &payload[offset..offset + 4];
        if (tag == b"INAM" || tag == b"TITL") && tags.title.is_none() && !text.is_empty() {
            tags.title = Some(text.to_owned());
        } else if tag == b"IART" && tags.artist.is_none() && !text.is_empty() {
            tags.artist = Some(text.to_owned());
        }
        offset = body.saturating_add(size).saturating_add(size & 1);
    }
}

/// `smpl` 块 payload → 第一个 loop 的半开窗口。
fn parse_smpl_loop(payload: &[u8]) -> Option<(u64, u64)> {
    if payload.len() < 52 {
        return None;
    }
    let word = |offset: usize| {
        u32::from_le_bytes([
            payload[offset],
            payload[offset + 1],
            payload[offset + 2],
            payload[offset + 3],
        ])
    };
    if word(28) == 0 {
        return None;
    }
    let start = u64::from(word(44));
    let end = u64::from(word(48)).saturating_add(1);
    (end > start).then_some((start, end))
}

/// P3 流式：逐包解码器（磁盘线程的压缩格式腿）。
pub struct StreamingDecoder<'s> {
    reader: Box<dyn FormatReader + 's>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    sample_rate: u32,
    declared_frames: Option<u64>,
    /// 容器/编解码参数里声明的声道数（首包解码前也能读到）。
    header_channels: Option<u16>,
    declared_bit_depth: Option<u16>,
    encoder_delay_frames: Option<u32>,
    encoder_padding_frames: Option<u32>,
    tags: DecodeTags,
    options: DecodeOptions,
    max_duration_frames: u64,
    layout: Option<(u16, PcmFormat)>,
    decoded_frames: u64,
    idle_packets: limits::IdleGuard,
    /// 本包解出的交错样本（复用缓冲，⛔ 不是余量：每次新包覆盖它）。
    packet_buf: Vec<f32>,
    /// 跨 `fill` 调用的余量：只存**整帧**（交错），下次 `fill` 先排空它。
    pending: Vec<f32>,
    /// `pending` 里**已消费**的样本数（消费游标；`pending[..pending_start]` 是
    pending_start: usize,
    /// `pending` 里的帧数。
    pending_frames: usize,
    /// 已读到流末尾（`next_packet` 返回 `None`）。
    finished: bool,
}

/// `fill` 内部一包的处理结果（包内 idle 的包已在循环里跳过，不到这里）。
enum PacketStep {
    /// 本包解出 `frames` 帧，样本在 `packet_buf` 里（交错）。
    Ready { frames: usize },
    /// 流已尽。
    Eof,
}

impl<'s> StreamingDecoder<'s> {
    /// 从任意 [`MediaSource`] 搭建流式解码器（与 [`decode_source`] 改前的
    pub fn open_source(
        mut source: Box<dyn MediaSource + 's>,
        hint: &Hint,
        options: &DecodeOptions,
    ) -> DecodeResult<Self> {
        let mut source: Box<dyn MediaSource + 's> = if source.is_seekable() {
            source
        } else {
            let bytes = slurp_unseekable(&mut *source, options.budget.max_input_bytes)?;
            Box::new(Cursor::new(bytes))
        };
        if let Some(len) = source.byte_len() {
            limits::check_input_len(len, &options.budget)?;
        }
        let riff_tags = read_riff_metadata(&mut *source);
        precheck_riff_wave_fmt(&mut *source)?;
        let stream = MediaSourceStream::new(source, Default::default());
        let mut reader = symphonia::default::get_probe()
            .probe(
                hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|err| match err {
                SymphoniaError::Unsupported(_) => DecodeError::UnsupportedFormat,
                other => DecodeError::from_symphonia(&other),
            })?;
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or(DecodeError::NoAudioTrack)?;
        let track_id = track.id;
        let declared_frames = track.num_frames;
        let encoder_delay_frames = track.delay;
        let encoder_padding_frames = track.padding;
        let codec_params = track
            .codec_params
            .clone()
            .ok_or(DecodeError::MissingCodecParameters)?;
        let audio_params = codec_params.audio().ok_or(DecodeError::NoAudioTrack)?;
        let sample_rate = audio_params
            .sample_rate
            .ok_or(DecodeError::MissingSampleRate)?;
        let declared_bit_depth = audio_params
            .bits_per_sample
            .and_then(|b| u16::try_from(b).ok());
        let header_channels = audio_params
            .channels
            .as_ref()
            .and_then(|channels| u16::try_from(channels.count()).ok());
        let mut tags = read_decode_tags(&mut *reader, track_id);
        if tags.title.is_none() {
            tags.title = riff_tags.title;
        }
        if tags.artist.is_none() {
            tags.artist = riff_tags.artist;
        }
        tags.loop_start_frames = riff_tags.loop_start_frames;
        tags.loop_end_frames = riff_tags.loop_end_frames;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
            .map_err(|err| DecodeError::from_symphonia(&err))?;
        limits::check_layout(
            1,
            sample_rate,
            declared_frames.unwrap_or(0),
            &options.budget,
        )?;
        let max_duration_frames = options.budget.max_duration_frames(sample_rate);
        Ok(Self {
            reader,
            decoder,
            track_id,
            sample_rate,
            declared_frames,
            header_channels,
            declared_bit_depth,
            encoder_delay_frames,
            encoder_padding_frames,
            tags,
            options: *options,
            max_duration_frames,
            layout: None,
            decoded_frames: 0,
            idle_packets: limits::IdleGuard::new(),
            packet_buf: Vec::new(),
            pending: Vec::new(),
            pending_start: 0,
            pending_frames: 0,
            finished: false,
        })
    }

    /// 从文件路径搭建（与 [`decode_path`] 同一条：元数据长度闸门、
    pub fn open_path(path: &Path, options: &DecodeOptions) -> DecodeResult<Self> {
        let len = std::fs::metadata(path)?.len();
        limits::check_input_len(len, &options.budget)?;
        let file = File::open(path)?;
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        Self::open_source(Box::new(file), &hint, options)
    }

    /// 采样率（Hz；搭建时已知）。
    #[must_use]
    pub fn sample_hz(&self) -> u32 {
        self.sample_rate
    }

    /// 声道数（首包解出前为 `None`）。
    #[must_use]
    pub fn channels(&self) -> Option<u16> {
        self.layout.map(|(channels, _)| channels)
    }

    /// 已锁定的样本格式（首包解出前为 `None`）。
    #[must_use]
    pub fn pcm_format(&self) -> Option<PcmFormat> {
        self.layout.map(|(_, format)| format)
    }

    /// 已解出的帧数（含已写进 `out` 与暂存余量的全部）。
    #[must_use]
    pub fn decoded_frames(&self) -> u64 {
        self.decoded_frames
    }

    /// 是否已读到流末尾。
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// 声明帧数（`None` = 容器未声明，如 FLAC `total_samples == 0`）。
    #[must_use]
    pub fn declared_frames(&self) -> Option<u64> {
        self.declared_frames
    }

    /// 声明位深（`None` = 容器未声明）。
    #[must_use]
    pub fn declared_bit_depth(&self) -> Option<u16> {
        self.declared_bit_depth
    }

    /// 编码器 delay（帧；只记账，不修剪）。
    #[must_use]
    pub fn encoder_delay_frames(&self) -> Option<u32> {
        self.encoder_delay_frames
    }

    /// 编码器 padding（帧；只记账，不修剪）。
    #[must_use]
    pub fn encoder_padding_frames(&self) -> Option<u32> {
        self.encoder_padding_frames
    }

    /// 容器标签里可透传的标题、艺术家与循环点。
    #[must_use]
    pub fn tags(&self) -> &DecodeTags {
        &self.tags
    }

    /// 消费游标越过剩余样本的一半时压缩一次 `pending`（搬移成本按几何级数摊薄）。
    fn compact_pending(&mut self) {
        if self.pending_start >= self.pending.len() / 2 {
            self.pending.drain(..self.pending_start);
            self.pending_start = 0;
        }
    }

    /// 往 `out` 里写整帧交错样本，返回写出的**帧数**。
    pub fn fill(&mut self, out: &mut [f32]) -> DecodeResult<usize> {
        if self.finished {
            return Ok(0);
        }
        let mut written = 0usize;
        if self.pending_frames > 0 {
            let channels = self.channels().ok_or(DecodeError::EmptyStream)? as usize;
            let capacity_frames = out.len() / channels;
            let take = self.pending_frames.min(capacity_frames);
            let take_samples = take * channels;
            let start = self.pending_start;
            out[..take_samples].copy_from_slice(&self.pending[start..start + take_samples]);
            self.pending_start += take_samples;
            self.pending_frames -= take;
            written += take;
            if self.pending_frames > 0 {
                self.compact_pending();
                return Ok(written);
            }
            self.pending.clear();
            self.pending_start = 0;
        }
        while !self.finished {
            match self.decode_packet_into_buf()? {
                PacketStep::Eof => {
                    self.finished = true;
                    break;
                }
                PacketStep::Ready { frames } => {
                    let channels = self.channels().ok_or(DecodeError::EmptyStream)? as usize;
                    let capacity_frames = (out.len() / channels).saturating_sub(written);
                    if capacity_frames == 0 {
                        self.pending
                            .extend_from_slice(&self.packet_buf[..frames * channels]);
                        self.pending_frames += frames;
                        break;
                    }
                    let take = frames.min(capacity_frames);
                    let take_samples = take * channels;
                    let start = written * channels;
                    out[start..start + take_samples]
                        .copy_from_slice(&self.packet_buf[..take_samples]);
                    written += take;
                    if take < frames {
                        self.pending
                            .extend_from_slice(&self.packet_buf[take_samples..frames * channels]);
                        self.pending_frames += frames - take;
                        break;
                    }
                }
            }
        }
        Ok(written)
    }

    /// 解一包进 `packet_buf`（包内 idle 的包在内部循环里跳过）。
    fn decode_packet_into_buf(&mut self) -> DecodeResult<PacketStep> {
        loop {
            let packet = match self.reader.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(PacketStep::Eof),
                Err(err) => return Err(DecodeError::from_symphonia(&err)),
            };
            if packet.track_id != self.track_id {
                bump_idle(&mut self.idle_packets)?;
                continue;
            }
            let buffer = match self.decoder.decode(&packet) {
                Ok(buffer) => buffer,
                Err(SymphoniaError::DecodeError(_)) => {
                    bump_idle(&mut self.idle_packets)?;
                    continue;
                }
                Err(err) => return Err(DecodeError::from_symphonia(&err)),
            };
            let frames_in_buffer = buffer.frames();
            let planes = buffer.num_planes();
            let total = buffer.samples_interleaved();
            if frames_in_buffer == 0 || total == 0 {
                bump_idle(&mut self.idle_packets)?;
                continue;
            }
            if planes == 0 || frames_in_buffer.checked_mul(planes) != Some(total) {
                return Err(DecodeError::InconsistentLayout {
                    detail: format!(
                        "buffer reports {total} interleaved samples but {frames_in_buffer} frames \
                         x {planes} planes"
                    ),
                });
            }
            let projected_frames = self
                .decoded_frames
                .saturating_add(u64::try_from(frames_in_buffer).unwrap_or(u64::MAX));
            if projected_frames > self.max_duration_frames {
                return Err(DecodeError::Budget(LimitViolation::DurationTooLong {
                    frames: projected_frames,
                    sample_rate: self.sample_rate,
                    seconds: projected_frames / u64::from(self.sample_rate),
                    limit_secs: self.options.budget.max_duration_secs,
                }));
            }
            let channels = u16::try_from(planes).map_err(|_| {
                DecodeError::Budget(LimitViolation::TooManyChannels {
                    channels: u16::MAX,
                    limit: self.options.budget.max_channels,
                })
            })?;
            let buffer_format = PcmFormat::from_buffer(&buffer);
            match self.layout {
                None => {
                    limits::check_layout(channels, self.sample_rate, 0, &self.options.budget)?;
                    self.layout = Some((channels, buffer_format));
                }
                Some((locked_channels, locked_format)) => {
                    if locked_channels != channels {
                        return Err(DecodeError::InconsistentLayout {
                            detail: format!(
                                "channel count changed mid-stream: {locked_channels} -> {channels}"
                            ),
                        });
                    }
                    if locked_format != buffer_format {
                        return Err(DecodeError::InconsistentLayout {
                            detail: format!(
                                "sample format changed mid-stream: {locked_format:?} -> {buffer_format:?}"
                            ),
                        });
                    }
                }
            }
            if self.packet_buf.len() < total {
                self.packet_buf.resize(total, 0.0);
            }
            buffer.copy_to_slice_interleaved(&mut self.packet_buf[..total]);
            if buffer_format.is_float()
                && let Some(position) = self.packet_buf[..total].iter().position(|s| !s.is_finite())
            {
                let base = self.decoded_frames.saturating_mul(u64::from(channels));
                let offset = base.saturating_add(u64::try_from(position).unwrap_or(u64::MAX));
                let per_frame = u64::from(channels).max(1);
                return Err(DecodeError::Malformed {
                    detail: format!(
                        "decoded float sample {offset} is not finite (NaN or ±inf): frame {} \
                         channel {}; a non-finite sample would poison every downstream stage",
                        offset / per_frame,
                        offset % per_frame
                    ),
                });
            }
            self.decoded_frames = projected_frames;
            self.idle_packets.reset();
            return Ok(PacketStep::Ready {
                frames: frames_in_buffer,
            });
        }
    }
}

/// 把一个已经擦除类型的媒体源解码为资产。
pub fn decode_source<'s>(
    source: Box<dyn MediaSource + 's>,
    hint: &Hint,
    options: &DecodeOptions,
) -> DecodeResult<DecodedAsset> {
    let mut decoder = StreamingDecoder::open_source(source, hint, options)?;
    let sample_budget = options.budget.interleaved_samples_limit();
    let mut samples: Vec<f32> = Vec::new();
    let mut preallocated = false;
    while !decoder.finished {
        let frames = match decoder.decode_packet_into_buf()? {
            PacketStep::Eof => {
                decoder.finished = true;
                break;
            }
            PacketStep::Ready { frames } => frames,
        };
        let channels = decoder.channels().ok_or(DecodeError::EmptyStream)?;
        if !preallocated {
            preallocated = true;
            if let Some(declared) = decoder.declared_frames() {
                let est = declared
                    .saturating_mul(u64::from(channels))
                    .min(sample_budget);
                if let Ok(cap) = usize::try_from(est) {
                    let _ = samples.try_reserve_exact(cap);
                }
            }
        }
        let total = frames * usize::from(channels);
        let projected =
            samples
                .len()
                .checked_add(total)
                .ok_or(DecodeError::InconsistentLayout {
                    detail: "decoded sample count overflowed usize".to_owned(),
                })?;
        let projected = u64::try_from(projected).unwrap_or(u64::MAX);
        if projected > sample_budget {
            return Err(DecodeError::Budget(LimitViolation::PcmBudgetExceeded {
                frames: projected / u64::from(channels),
                channels,
                samples: projected,
                limit_samples: sample_budget,
            }));
        }
        samples.try_reserve(total).map_err(|_| {
            DecodeError::Budget(LimitViolation::AllocationRefused {
                samples: u64::try_from(total).unwrap_or(u64::MAX),
            })
        })?;
        samples.extend_from_slice(&decoder.packet_buf[..total]);
    }

    let (channels, pcm_format) = decoder.layout.ok_or(DecodeError::EmptyStream)?;
    let frames = u64::try_from(samples.len() / usize::from(channels)).unwrap_or(u64::MAX);
    if frames == 0 {
        return Err(DecodeError::EmptyStream);
    }
    limits::check_layout(channels, decoder.sample_hz(), frames, &options.budget)?;

    let duration_tolerance = duration::effective_tolerance(
        options.duration_tolerance_frames,
        decoder.encoder_delay_frames(),
        decoder.encoder_padding_frames(),
    );
    let outcome = duration::reconcile(decoder.declared_frames(), frames, duration_tolerance);
    if options.verify_declared_duration {
        outcome.into_result()?;
    }

    Ok(DecodedAsset::new(
        DecodeFacts {
            channels,
            sample_rate: decoder.sample_hz(),
            pcm_format,
            declared_bit_depth: decoder.declared_bit_depth(),
            declared_frames: decoder.declared_frames(),
            encoder_delay_frames: decoder.encoder_delay_frames(),
            encoder_padding_frames: decoder.encoder_padding_frames(),
            duration: outcome,
            tags: decoder.tags().clone(),
        },
        samples,
    ))
}

/// RIFF 块头的扫描预算（畸形文件可以声明无数个 0 长度块）。
const RIFF_PRECHECK_MAX_CHUNKS: u32 = 4_096;

/// RIFF/WAVE 的 `fmt ` 块里 `WAVE_FORMAT_PCM` 的格式标签（`wFormatTag = 0x0001`）。
const WAVE_FORMAT_PCM: u16 = 0x0001;

/// [`slurp_unseekable`] 一次从源里读入的字节数：64 KiB。
const SLURP_CHUNK_BYTES: usize = 64 * 1024;

/// RIFF/WAVE 的 `fmt ` 块里 `WAVE_FORMAT_EXTENSIBLE` 的格式标签（`wFormatTag = 0xFFFE`）。
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// `fmt ` 块里 `WAVE_FORMAT_EXTENSIBLE` 的 `sub_format_guid`：会用**声道掩码**定位声道的
const WAVE_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`（同 [`WAVE_SUBTYPE_PCM`] 的说明）。
const WAVE_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// `KSDATAFORMAT_SUBTYPE_ALAW`（同 [`WAVE_SUBTYPE_PCM`] 的说明）。
const WAVE_SUBTYPE_ALAW: [u8; 16] = [
    0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// `KSDATAFORMAT_SUBTYPE_MULAW`（同 [`WAVE_SUBTYPE_PCM`] 的说明）。
const WAVE_SUBTYPE_MULAW: [u8; 16] = [
    0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// 在探测之前拒掉会让上游 RIFF 解析器整型溢出的 `fmt ` 声明。
fn precheck_riff_wave_fmt(source: &mut dyn MediaSource) -> DecodeResult<()> {
    if !source.is_seekable() {
        return Ok(());
    }
    #[allow(clippy::seek_from_current)]
    let Ok(start) = source.seek(SeekFrom::Current(0)) else {
        return Ok(());
    };
    let outcome = scan_riff_for_fmt(source);
    source.seek(SeekFrom::Start(start))?;
    outcome
}

/// [`precheck_riff_wave_fmt`] 的扫描主体。
fn scan_riff_for_fmt(source: &mut dyn MediaSource) -> DecodeResult<()> {
    let mut header = [0u8; 12];
    if source.read_exact(&mut header).is_err() {
        return Ok(());
    }
    if header[0..4] != b"RIFF"[..] || header[8..12] != b"WAVE"[..] {
        return Ok(());
    }
    let riff_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if riff_len < 4 {
        return Ok(());
    }
    let parent_len = if riff_len == u32::MAX {
        None
    } else {
        Some(u64::from(riff_len) - 4)
    };

    let mut consumed: u64 = 0;
    for _ in 0..RIFF_PRECHECK_MAX_CHUNKS {
        if parent_len.is_some_and(|limit| consumed >= limit) {
            return Ok(());
        }
        if consumed & 1 == 1 {
            let mut pad = [0u8; 1];
            if source.read_exact(&mut pad).is_err() {
                return Ok(());
            }
            consumed += 1;
        }
        if parent_len.is_some_and(|limit| consumed + 8 > limit) {
            return Ok(());
        }
        let mut chunk = [0u8; 8];
        if source.read_exact(&mut chunk).is_err() {
            return Ok(());
        }
        consumed += 8;
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        if chunk[0..4] == b"fmt "[..] {
            let mut body = [0u8; 16];
            if source.read_exact(&mut body).is_err() {
                return Ok(());
            }
            let format_tag = u16::from_le_bytes([body[0], body[1]]);
            let num_channels = u16::from_le_bytes([body[2], body[3]]);
            let bits_per_sample = u16::from_le_bytes([body[14], body[15]]);
            if format_tag == WAVE_FORMAT_PCM {
                let bytes_per_sample = match bits_per_sample {
                    8 | 16 | 24 | 32 => u32::from(bits_per_sample / 8),
                    _ => return Ok(()),
                };
                if u32::from(num_channels) * bytes_per_sample > u32::from(u16::MAX) {
                    return Err(DecodeError::Malformed {
                        detail: format!(
                            "WAV fmt declares {num_channels} channels at {bits_per_sample} bits \
                             per sample: the RIFF parser computes \
                             num_channels * (bits_per_sample / 8) in u16 and would overflow \
                             (symphonia-format-riff src/wave/chunks.rs:100)"
                        ),
                    });
                }
            } else if format_tag == WAVE_FORMAT_EXTENSIBLE {
                refuse_extensible_fmt_shift_overflow(source, size, num_channels, bits_per_sample)?;
            }
            return Ok(());
        }
        let skip = u64::from(size).saturating_add(u64::from(size & 1));
        consumed = consumed.saturating_add(skip);
        let advance = i64::try_from(skip).unwrap_or(i64::MAX);
        if source.seek(SeekFrom::Current(advance)).is_err() {
            return Ok(());
        }
    }
    Err(DecodeError::Malformed {
        detail: format!(
            "RIFF/WAVE has more than {RIFF_PRECHECK_MAX_CHUNKS} chunks before its fmt chunk; \
             refusing to hand the file to the parser"
        ),
    })
}

/// 上游 `read_ext_fmt` → `fix_wave_channel_mask` 的**未检查移位**：只拒这一份输入。
fn refuse_extensible_fmt_shift_overflow(
    source: &mut dyn MediaSource,
    size: u32,
    num_channels: u16,
    bits_per_sample: u16,
) -> DecodeResult<()> {
    if size < 40 {
        return Ok(());
    }
    let mut ext = [0u8; 24];
    if source.read_exact(&mut ext).is_err() {
        return Ok(());
    }
    if u16::from_le_bytes([ext[0], ext[1]]) != 22 {
        return Ok(());
    }
    let valid_bits = u16::from_le_bytes([ext[2], ext[3]]);
    if !bits_per_sample.is_multiple_of(8) {
        return Ok(());
    }
    let channel_mask = u32::from_le_bytes([ext[4], ext[5], ext[6], ext[7]]);
    let sub_format = &ext[8..24];
    if !reaches_the_wave_channel_mask_fix(sub_format, bits_per_sample, valid_bits) {
        return Ok(());
    }
    if !would_channel_mask_fix_overflow(num_channels, channel_mask) {
        return Ok(());
    }
    Err(DecodeError::Malformed {
        detail: format!(
            "WAV fmt (WAVE_FORMAT_EXTENSIBLE) declares {num_channels} channels at \
             {bits_per_sample} bits per sample with channel mask {channel_mask:#010x}: the RIFF \
             parser's channel-mask fix-up would shift-overflow (symphonia-format-riff \
             wave/chunks.rs line 690)"
        ),
    })
}

/// 上游 `read_ext_fmt` 读完 40 字节块体之后，会不会走到 `fix_wave_channel_mask`。
fn reaches_the_wave_channel_mask_fix(
    sub_format: &[u8],
    bits_per_sample: u16,
    valid_bits: u16,
) -> bool {
    if sub_format == WAVE_SUBTYPE_PCM {
        matches!(bits_per_sample, 8 | 16 | 24 | 32) && valid_bits <= bits_per_sample
    } else if sub_format == WAVE_SUBTYPE_IEEE_FLOAT {
        matches!(bits_per_sample, 32 | 64) && valid_bits == bits_per_sample
    } else if sub_format == WAVE_SUBTYPE_ALAW || sub_format == WAVE_SUBTYPE_MULAW {
        bits_per_sample == 8
    } else {
        false
    }
}

/// 上游 `fix_wave_channel_mask` 里那次移位会不会 panic。
fn would_channel_mask_fix_overflow(num_channels: u16, channel_mask: u32) -> bool {
    if u32::from(num_channels) >= channel_mask.count_ones() + 32 {
        return true;
    }
    if channel_mask.count_ones() >= u32::from(num_channels) {
        return false;
    }
    (!channel_mask).leading_ones() == 0
}

/// 不可回退源允许的**连续无进展读取**次数（[`std::io::ErrorKind::Interrupted`] 重试的上界）。
fn unseekable_retry_allowance(max_input_bytes: u64) -> u64 {
    (max_input_bytes / SLURP_CHUNK_BYTES as u64).saturating_add(1)
}

/// 把一份**不可回退**的输入整份读进内存，并在读取过程中施加输入字节闸门。
fn slurp_unseekable(source: &mut dyn MediaSource, max_input_bytes: u64) -> DecodeResult<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut chunk = [0u8; SLURP_CHUNK_BYTES];
    let mut retries: u64 = 0;
    let allowance = unseekable_retry_allowance(max_input_bytes);
    loop {
        match source.read(&mut chunk) {
            Ok(0) => return Ok(bytes),
            Ok(filled) => {
                let projected = u64::try_from(bytes.len())
                    .unwrap_or(u64::MAX)
                    .saturating_add(u64::try_from(filled).unwrap_or(u64::MAX));
                if projected > max_input_bytes {
                    return Err(DecodeError::Budget(LimitViolation::InputTooLarge {
                        bytes: projected,
                        limit: max_input_bytes,
                    }));
                }
                bytes.try_reserve(filled).map_err(|_| {
                    DecodeError::Budget(LimitViolation::AllocationRefused {
                        samples: u64::try_from(filled).unwrap_or(u64::MAX),
                    })
                })?;
                bytes.extend_from_slice(&chunk[..filled]);
                retries = 0;
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                retries = retries.saturating_add(1);
                if retries > allowance {
                    return Err(err.into());
                }
            }
            Err(err) => return Err(err.into()),
        }
    }
}

/// 记录"这一轮没有产出样本"，超过闸门即报错 [MUST-GATE-011]。
fn bump_idle(idle: &mut limits::IdleGuard) -> DecodeResult<()> {
    if idle.bump() {
        return Err(DecodeError::Malformed {
            detail: format!(
                "demuxer stopped making progress: {} consecutive packets produced no audio",
                limits::MAX_IDLE_PACKETS
            ),
        });
    }
    Ok(())
}

/// 把任意 `Read + Seek` 包装成 symphonia 能吃的 [`MediaSource`]。
pub struct MeasuredSource<R> {
    inner: R,
    len: u64,
}

impl<R> MeasuredSource<R>
where
    R: Read + Seek + Send + Sync,
{
    /// 包一层并量出长度；构造后 reader 的位置与调用前相同。
    pub fn new(mut inner: R) -> std::io::Result<Self> {
        let start = inner.stream_position()?;
        let end = inner.seek(SeekFrom::End(0))?;
        inner.seek(SeekFrom::Start(start))?;
        Ok(Self { inner, len: end })
    }
}

impl<R> Read for MeasuredSource<R>
where
    R: Read + Seek + Send + Sync,
{
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<R> Seek for MeasuredSource<R>
where
    R: Read + Seek + Send + Sync,
{
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl<R> MediaSource for MeasuredSource<R>
where
    R: Read + Seek + Send + Sync,
{
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 立体声 48 kHz、2 帧、16-bit 的最小 AIFF/AIFC 夹具。
    fn aiff_fixture(aifc: bool) -> Vec<u8> {
        let mut comm = Vec::new();
        comm.extend_from_slice(&2u16.to_be_bytes());
        comm.extend_from_slice(&2u32.to_be_bytes());
        comm.extend_from_slice(&16u16.to_be_bytes());
        // 48000 的 IEEE 754 80-bit 扩展浮点（大端）。
        comm.extend_from_slice(&[0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]);
        if aifc {
            comm.extend_from_slice(b"NONE");
        }
        let mut ssnd = vec![0u8; 8];
        for sample in [16384i16, -16384, 0, 8192] {
            ssnd.extend_from_slice(&sample.to_be_bytes());
        }
        let mut form = Vec::new();
        form.extend_from_slice(b"FORM");
        let body_len = (4 + 8 + comm.len() + 8 + ssnd.len()) as u32;
        form.extend_from_slice(&body_len.to_be_bytes());
        form.extend_from_slice(if aifc { b"AIFC" } else { b"AIFF" });
        form.extend_from_slice(b"COMM");
        form.extend_from_slice(&(comm.len() as u32).to_be_bytes());
        form.extend_from_slice(&comm);
        form.extend_from_slice(b"SSND");
        form.extend_from_slice(&(ssnd.len() as u32).to_be_bytes());
        form.extend_from_slice(&ssnd);
        form
    }

    #[test]
    fn probe_path_reads_aiff_family_headers() {
        let dir = std::env::temp_dir().join(format!("yeban-probe-aiff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        for (name, aifc) in [("a.aif", false), ("b.aiff", false), ("c.aifc", true)] {
            let path = dir.join(name);
            std::fs::write(&path, aiff_fixture(aifc)).expect("write fixture");
            let probe = probe_path(&path).expect("AIFF probe must succeed");
            assert_eq!(probe.channels, 2, "{name}");
            assert_eq!(probe.sample_rate, 48_000, "{name}");
            assert_eq!(probe.declared_frames, Some(2), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
