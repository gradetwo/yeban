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

/// 内存单遍 WAV 快速解码的文件体积上限（64 MiB；超限走流式读取避免整文件读入内存）。
pub(crate) const FAST_WAV_MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// 解码磁盘上的文件。
pub fn decode_path(path: &Path, options: &DecodeOptions) -> DecodeResult<DecodedAsset> {
    let len = std::fs::metadata(path)?.len();
    limits::check_input_len(len, &options.budget)?;
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if ext.eq_ignore_ascii_case("aif")
            || ext.eq_ignore_ascii_case("aiff")
            || ext.eq_ignore_ascii_case("aifc")
        {
            let bytes = std::fs::read(path)?;
            return crate::aiff::decode_aiff_bytes(&bytes, options);
        }
        if len <= FAST_WAV_MAX_FILE_BYTES
            && (ext.eq_ignore_ascii_case("wav") || ext.eq_ignore_ascii_case("wave"))
        {
            let bytes = std::fs::read(path)?;
            if let Some(asset) = try_decode_fast_wav_bytes(&bytes, options)? {
                return Ok(asset);
            }
            let mut hint = Hint::new();
            hint.with_extension(ext);
            return decode_source(Box::new(Cursor::new(bytes)), &hint, options);
        }
    }
    let file = File::open(path)?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    decode_source(Box::new(file), &hint, options)
}

/// 解码已读入内存的字节（保留扩展名提示，供 [`crate::asset::import_path`] 单次读盘复用）。
pub(crate) fn decode_owned_bytes_with_hint(
    bytes: Vec<u8>,
    ext: Option<&str>,
    options: &DecodeOptions,
) -> DecodeResult<DecodedAsset> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    limits::check_input_len(len, &options.budget)?;
    if crate::aiff::is_aiff_bytes(&bytes) {
        return crate::aiff::decode_aiff_bytes(&bytes, options);
    }
    if bytes.len() >= 12
        && &bytes[0..4] == b"RIFF"
        && &bytes[8..12] == b"WAVE"
        && let Some(asset) = try_decode_fast_wav_bytes(&bytes, options)?
    {
        return Ok(asset);
    }
    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    decode_source(Box::new(Cursor::new(bytes)), &hint, options)
}

/// 只读**容器/编解码文件头**的探针（不解码任何帧）。
pub fn probe_path(path: &Path) -> DecodeResult<MediaProbe> {
    let len = std::fs::metadata(path)?.len();
    let defaults = PcmBudget::default();
    limits::check_input_len(len, &defaults)?;
    let options = DecodeOptions {
        budget: PcmBudget {
            max_pcm_bytes: u64::MAX,
            max_duration_secs: u64::MAX,
            ..defaults
        },
        ..DecodeOptions::default()
    };
    let mut file = File::open(path)?;
    let mut header_buf = [0_u8; 512];
    let target = usize::try_from(len.min(header_buf.len() as u64)).unwrap_or(header_buf.len());
    let mut filled = 0usize;
    while filled < target {
        match file.read(&mut header_buf[filled..target]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err.into()),
        }
    }
    // AIFF/AIFC 走自研解码腿（symphonia aiff feature 刻意不启用），探针
    // 须同口径分派，否则可解码的 AIFF 会被误判不支持。按魔数判定，
    // .aif/.aiff/.aifc 后缀与误命名文件一并覆盖。
    if crate::aiff::is_aiff_bytes(&header_buf[..filled]) {
        let probe = match crate::aiff::probe_aiff_bytes(&header_buf[..filled]) {
            Ok(probe) => probe,
            Err(_) => {
                let bytes = std::fs::read(path)?;
                crate::aiff::probe_aiff_bytes(&bytes)?
            }
        };
        if probe.channels > 2 {
            return Err(DecodeError::TooManyStreamChannels {
                channels: probe.channels,
                limit: 2,
            });
        }
        return Ok(probe);
    }
    if let Some(probe) = try_probe_fast_wav_prefix(&header_buf[..filled], len, &options)? {
        return Ok(probe);
    }
    file.seek(SeekFrom::Start(0))?;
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
    let len = std::fs::metadata(path)?.len();
    limits::check_input_len(len, &options.budget)?;
    if len <= FAST_WAV_MAX_FILE_BYTES
        && let Some(ext) = path.extension().and_then(|e| e.to_str())
    {
        if ext.eq_ignore_ascii_case("wav") || ext.eq_ignore_ascii_case("wave") {
            let bytes = std::fs::read(path)?;
            if let Some(mono) = try_decode_fast_wav_mono_ch0(&bytes, options)? {
                return Ok(mono);
            }
            let mut hint = Hint::new();
            hint.with_extension(ext);
            let asset = decode_source(Box::new(Cursor::new(bytes)), &hint, options)?;
            return Ok(extract_mono_ch0(asset));
        }
        if ext.eq_ignore_ascii_case("aiff")
            || ext.eq_ignore_ascii_case("aif")
            || ext.eq_ignore_ascii_case("aifc")
        {
            let bytes = std::fs::read(path)?;
            if crate::aiff::is_aiff_bytes(&bytes) {
                return crate::aiff::decode_aiff_mono_ch0(&bytes, options);
            }
        }
    }
    let asset = decode_path(path, options)?;
    Ok(extract_mono_ch0(asset))
}

/// 从已解码资产提取声道 0（单声道零拷贝，立体声固定步长 `as_chunks::<2>` 利于向量化）。
fn extract_mono_ch0(asset: DecodedAsset) -> MonoSample {
    let channels = asset.channels().max(1);
    let sample_hz = asset.sample_rate();
    let pcm = if channels == 1 {
        asset.into_samples()
    } else if channels == 2 {
        asset
            .samples()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[l, _]| l)
            .collect()
    } else {
        let stride = usize::from(channels);
        asset.samples().iter().step_by(stride).copied().collect()
    };
    MonoSample {
        pcm,
        sample_hz,
        channels,
    }
}

/// 解码内存里的一段字节（不复制输入，借用即可）。
pub fn decode_bytes(bytes: &[u8], options: &DecodeOptions) -> DecodeResult<DecodedAsset> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    limits::check_input_len(len, &options.budget)?;
    if crate::aiff::is_aiff_bytes(bytes) {
        return crate::aiff::decode_aiff_bytes(bytes, options);
    }
    if bytes.len() >= 12
        && &bytes[0..4] == b"RIFF"
        && &bytes[8..12] == b"WAVE"
        && let Some(asset) = try_decode_fast_wav_bytes(bytes, options)?
    {
        return Ok(asset);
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
        let riff_tags = precheck_and_read_riff_metadata(&mut *source)?;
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
                && let Some(position) = first_non_finite_f32(&self.packet_buf[..total])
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

    /// 直接把下一包交织解码写入调用方 `samples` 尾部，省去 `packet_buf` 中转拷贝。
    fn decode_packet_into_vec(
        &mut self,
        samples: &mut Vec<f32>,
        sample_budget: u64,
        preallocated: &mut bool,
    ) -> DecodeResult<PacketStep> {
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
            if !*preallocated {
                *preallocated = true;
                if let Some(declared) = self.declared_frames {
                    let est = declared
                        .saturating_mul(u64::from(channels))
                        .min(sample_budget);
                    if let Ok(cap) = usize::try_from(est) {
                        let _ = samples.try_reserve_exact(cap);
                    }
                }
            }
            let start = samples.len();
            let projected = start
                .checked_add(total)
                .ok_or(DecodeError::InconsistentLayout {
                    detail: "decoded sample count overflowed usize".to_owned(),
                })?;
            let projected_u64 = u64::try_from(projected).unwrap_or(u64::MAX);
            if projected_u64 > sample_budget {
                return Err(DecodeError::Budget(LimitViolation::PcmBudgetExceeded {
                    frames: projected_u64 / u64::from(channels),
                    channels,
                    samples: projected_u64,
                    limit_samples: sample_budget,
                }));
            }
            samples.try_reserve(total).map_err(|_| {
                DecodeError::Budget(LimitViolation::AllocationRefused {
                    samples: u64::try_from(total).unwrap_or(u64::MAX),
                })
            })?;
            samples.resize(projected, 0.0);
            buffer.copy_to_slice_interleaved(&mut samples[start..projected]);
            if buffer_format.is_float()
                && let Some(position) = first_non_finite_f32(&samples[start..projected])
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
        match decoder.decode_packet_into_vec(&mut samples, sample_budget, &mut preallocated)? {
            PacketStep::Eof => {
                decoder.finished = true;
                break;
            }
            PacketStep::Ready { .. } => {}
        }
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

/// RIFF/WAVE 的 `fmt ` 块里 `WAVE_FORMAT_IEEE_FLOAT` 的格式标签（`wFormatTag = 0x0003`）。
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;

/// 快速路径识别出的标准 RIFF/WAVE 布局。
struct FastWavHeader<'a> {
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    block_align: u16,
    pcm_format: PcmFormat,
    frames: u64,
    /// 一个 RIFF 里可能出现多个 `data` chunk（拼接语义）：按文件顺序保存每段负载。
    data: Vec<&'a [u8]>,
    tags: DecodeTags,
}

/// 解析标准 RIFF/WAVE `fmt ` 负载，返回 `(channels, sample_rate, bits_per_sample, block_align, pcm_format)`。
fn parse_fast_wav_fmt(payload: &[u8]) -> Option<(u16, u32, u16, u16, PcmFormat)> {
    if payload.len() < 16 {
        return None;
    }
    let format_tag = u16::from_le_bytes([payload[0], payload[1]]);
    let channels = u16::from_le_bytes([payload[2], payload[3]]);
    let sample_rate = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let block_align = u16::from_le_bytes([payload[12], payload[13]]);
    let bits_per_sample = u16::from_le_bytes([payload[14], payload[15]]);
    if channels == 0 || sample_rate == 0 {
        return None;
    }
    let pcm_format = match format_tag {
        WAVE_FORMAT_PCM => match bits_per_sample {
            16 => PcmFormat::S16,
            24 => PcmFormat::S24,
            32 => PcmFormat::S32,
            _ => return None,
        },
        WAVE_FORMAT_IEEE_FLOAT => match bits_per_sample {
            32 => PcmFormat::F32,
            _ => return None,
        },
        WAVE_FORMAT_EXTENSIBLE => {
            if payload.len() < 40 {
                return None;
            }
            let cb_size = u16::from_le_bytes([payload[16], payload[17]]);
            let valid_bits = u16::from_le_bytes([payload[18], payload[19]]);
            let channel_mask =
                u32::from_le_bytes([payload[20], payload[21], payload[22], payload[23]]);
            let sub_format = &payload[24..40];
            if cb_size != 22
                || valid_bits != bits_per_sample
                || would_channel_mask_fix_overflow(channels, channel_mask)
            {
                return None;
            }
            if sub_format == WAVE_SUBTYPE_PCM {
                match bits_per_sample {
                    16 => PcmFormat::S16,
                    24 => PcmFormat::S24,
                    32 => PcmFormat::S32,
                    _ => return None,
                }
            } else if sub_format == WAVE_SUBTYPE_IEEE_FLOAT {
                match bits_per_sample {
                    32 => PcmFormat::F32,
                    _ => return None,
                }
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let bytes_per_sample = bits_per_sample / 8;
    let expected_align = channels.checked_mul(bytes_per_sample)?;
    if block_align != expected_align || block_align == 0 {
        return None;
    }
    Some((
        channels,
        sample_rate,
        bits_per_sample,
        block_align,
        pcm_format,
    ))
}

/// 单次栈缓冲读头探针：标准 RIFF/WAVE 免实例化 symphonia 解码器。
fn try_probe_fast_wav_prefix(
    buf: &[u8],
    file_len: u64,
    options: &DecodeOptions,
) -> DecodeResult<Option<MediaProbe>> {
    if file_len < 44 {
        return Ok(None);
    }
    let filled = buf.len();
    if filled < 12 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WAVE" {
        return Ok(None);
    }
    let riff_len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if riff_len < 4 || riff_len == u32::MAX {
        return Ok(None);
    }
    let riff_end = 8u64 + u64::from(riff_len);
    if riff_end > file_len {
        return Ok(None);
    }

    let mut fmt_info: Option<(u16, u32, u16, u16, PcmFormat)> = None;
    let mut data_bytes: Option<u64> = None;
    let mut offset = 12usize;
    let mut chunks_seen = 0u32;

    while offset + 8 <= filled && (offset as u64) < riff_end {
        if chunks_seen >= RIFF_PRECHECK_MAX_CHUNKS {
            return Ok(None);
        }
        chunks_seen += 1;
        let tag = &buf[offset..offset + 4];
        let size = u64::from(u32::from_le_bytes([
            buf[offset + 4],
            buf[offset + 5],
            buf[offset + 6],
            buf[offset + 7],
        ]));
        let body = offset as u64 + 8;
        let Some(body_end) = body.checked_add(size) else {
            return Ok(None);
        };
        if body_end > riff_end {
            return Ok(None);
        }
        if tag == b"fmt " {
            if fmt_info.is_some() || body_end > filled as u64 {
                return Ok(None);
            }
            let Some(parsed) = parse_fast_wav_fmt(&buf[body as usize..body_end as usize]) else {
                return Ok(None);
            };
            if parsed.0 > 2 {
                return Ok(None);
            }
            fmt_info = Some(parsed);
            if data_bytes.is_some() {
                break;
            }
        } else if tag == b"data" {
            if data_bytes.is_some() {
                return Ok(None);
            }
            data_bytes = Some(size);
            // If more RIFF chunks follow this `data` chunk, keep scanning (or bail to
            // full parser) so dual-`data`-chunk WAVs are never truncated to chunk 1.
            let next_after = body_end.saturating_add(size & 1);
            if fmt_info.is_some() && next_after >= riff_end {
                break;
            }
        }
        let next = body_end.saturating_add(size & 1);
        if next > filled as u64 {
            return Ok(None);
        }
        offset = next as usize;
    }

    let (Some((channels, sample_rate, _, block_align, _)), Some(data_len)) = (fmt_info, data_bytes)
    else {
        return Ok(None);
    };
    let align = u64::from(block_align);
    if align == 0 || !data_len.is_multiple_of(align) {
        return Ok(None);
    }
    let frames = data_len / align;
    if frames == 0 {
        return Ok(None);
    }
    limits::check_layout(1, sample_rate, frames, &options.budget)?;
    Ok(Some(MediaProbe {
        channels,
        sample_rate,
        declared_frames: Some(frames),
    }))
}

/// 单遍解析标准 RIFF/WAVE 字节切片；遇到非标准格式、截断或含 ID3 标签时返回 `None` 交回 symphonia。
fn parse_fast_wav_header(bytes: &[u8]) -> Option<FastWavHeader<'_>> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let riff_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if riff_len < 4 || riff_len == u32::MAX {
        return None;
    }
    let riff_end = 8usize.checked_add(usize::try_from(riff_len).ok()?)?;
    if riff_end > bytes.len() {
        return None;
    }

    let mut fmt_info: Option<(u16, u32, u16, u16, PcmFormat)> = None;
    let mut data_chunks: Vec<&[u8]> = Vec::new();
    let mut tags = DecodeTags::default();
    let mut offset = 12usize;
    let mut chunks_seen = 0u32;

    while offset < riff_end {
        if chunks_seen >= RIFF_PRECHECK_MAX_CHUNKS {
            return None;
        }
        chunks_seen += 1;
        if offset + 8 > riff_end {
            return None;
        }
        let tag = &bytes[offset..offset + 4];
        let size = usize::try_from(u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]))
        .ok()?;
        let body = offset + 8;
        let body_end = body.checked_add(size)?;
        if body_end > riff_end {
            return None;
        }
        let payload = &bytes[body..body_end];

        if tag == b"fmt " {
            if fmt_info.is_some() {
                return None;
            }
            fmt_info = Some(parse_fast_wav_fmt(payload)?);
        } else if tag == b"data" {
            data_chunks.push(payload);
        } else if tag == b"smpl" {
            let take = payload.len().min(1024);
            if let Some((start, end)) = parse_smpl_loop(&payload[..take]) {
                tags.loop_start_frames = Some(start);
                tags.loop_end_frames = Some(end);
            }
        } else if tag == b"LIST" {
            let take = payload.len().min(4096);
            parse_riff_info_tags(&payload[..take], &mut tags);
        } else if tag == b"id3 " || tag == b"ID3 " {
            // 含 ID3 元数据时交回 symphonia，确保标准标签口径逐字一致。
            return None;
        }

        let pad = size & 1;
        offset = body_end.checked_add(pad)?.min(riff_end);
    }

    let (channels, sample_rate, bits_per_sample, block_align, pcm_format) = fmt_info?;
    let align = usize::from(block_align);
    if align == 0 || data_chunks.is_empty() {
        return None;
    }
    let mut total = 0usize;
    for chunk in &data_chunks {
        if !chunk.len().is_multiple_of(align) {
            return None;
        }
        total = total.checked_add(chunk.len())?;
    }
    if total == 0 {
        return None;
    }
    let frames = u64::try_from(total / align).ok()?;
    Some(FastWavHeader {
        channels,
        sample_rate,
        bits_per_sample,
        block_align,
        pcm_format,
        frames,
        data: data_chunks,
        tags,
    })
}

/// 向量化友好的非有限值检测：按 256 样本分块做无分支位运算归约，仅命中异常块时定位首个下标。
#[inline]
fn first_non_finite_f32(samples: &[f32]) -> Option<usize> {
    const EXP_MASK: u32 = 0x7f80_0000;
    for (chunk_idx, chunk) in samples.chunks(256).enumerate() {
        let mut bad = false;
        for &s in chunk {
            bad |= (s.to_bits() & EXP_MASK) == EXP_MASK;
        }
        if bad {
            let base = chunk_idx * 256;
            return chunk
                .iter()
                .position(|s| !s.is_finite())
                .map(|pos| base + pos);
        }
    }
    None
}

/// 校验快速 WAV 头的预算闸门，返回总交织样本数。
fn check_fast_wav_budget(
    header: &FastWavHeader<'_>,
    options: &DecodeOptions,
) -> DecodeResult<usize> {
    limits::check_layout(
        header.channels,
        header.sample_rate,
        header.frames,
        &options.budget,
    )?;
    let max_duration_frames = options.budget.max_duration_frames(header.sample_rate);
    if header.frames > max_duration_frames {
        return Err(DecodeError::Budget(LimitViolation::DurationTooLong {
            frames: header.frames,
            sample_rate: header.sample_rate,
            seconds: header.frames / u64::from(header.sample_rate),
            limit_secs: options.budget.max_duration_secs,
        }));
    }
    let total_samples_u64 = header
        .frames
        .checked_mul(u64::from(header.channels))
        .ok_or(DecodeError::InconsistentLayout {
            detail: "decoded sample count overflowed u64".to_owned(),
        })?;
    let sample_budget = options.budget.interleaved_samples_limit();
    if total_samples_u64 > sample_budget {
        return Err(DecodeError::Budget(LimitViolation::PcmBudgetExceeded {
            frames: header.frames,
            channels: header.channels,
            samples: total_samples_u64,
            limit_samples: sample_budget,
        }));
    }
    usize::try_from(total_samples_u64).map_err(|_| DecodeError::InconsistentLayout {
        detail: "decoded sample count overflowed usize".to_owned(),
    })
}

/// 单遍直接把标准 RIFF/WAVE 字节解码成 [`DecodedAsset`]（与 symphonia 逐位一致）。
fn try_decode_fast_wav_bytes(
    bytes: &[u8],
    options: &DecodeOptions,
) -> DecodeResult<Option<DecodedAsset>> {
    let Some(header) = parse_fast_wav_header(bytes) else {
        return Ok(None);
    };
    let total_samples = check_fast_wav_budget(&header, options)?;
    let mut samples: Vec<f32> = Vec::new();
    samples.try_reserve_exact(total_samples).map_err(|_| {
        DecodeError::Budget(LimitViolation::AllocationRefused {
            samples: u64::try_from(total_samples).unwrap_or(u64::MAX),
        })
    })?;

    match header.pcm_format {
        PcmFormat::S16 => {
            const SCALE: f32 = 1.0 / 32_768.0;
            for data in &header.data {
                let (chunks, _) = data.as_chunks::<2>();
                samples.extend(
                    chunks
                        .iter()
                        .map(|&c| f32::from(i16::from_le_bytes(c)) * SCALE),
                );
            }
        }
        PcmFormat::S24 => {
            const SCALE: f32 = 1.0 / 8_388_608.0;
            for data in &header.data {
                let (chunks, _) = data.as_chunks::<3>();
                samples.extend(chunks.iter().map(|&c| {
                    let s = i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8;
                    (s as f32) * SCALE
                }));
            }
        }
        PcmFormat::S32 => {
            const SCALE: f32 = 1.0 / 2_147_483_648.0;
            for data in &header.data {
                let (chunks, _) = data.as_chunks::<4>();
                samples.extend(
                    chunks
                        .iter()
                        .map(|&c| (i32::from_le_bytes(c) as f32) * SCALE),
                );
            }
        }
        PcmFormat::F32 => {
            for data in &header.data {
                let (chunks, _) = data.as_chunks::<4>();
                samples.extend(chunks.iter().map(|&c| f32::from_le_bytes(c)));
            }
            if let Some(index) = first_non_finite_f32(&samples) {
                let per_frame = u64::from(header.channels).max(1);
                let offset = u64::try_from(index).unwrap_or(u64::MAX);
                return Err(DecodeError::Malformed {
                    detail: format!(
                        "decoded float sample {offset} is not finite (NaN or ±inf): frame {} \
                         channel {}; a non-finite sample would poison every downstream stage",
                        offset / per_frame,
                        offset % per_frame
                    ),
                });
            }
        }
        _ => return Ok(None),
    }

    let duration_tolerance =
        duration::effective_tolerance(options.duration_tolerance_frames, None, None);
    let outcome = duration::reconcile(Some(header.frames), header.frames, duration_tolerance);
    if options.verify_declared_duration {
        outcome.into_result()?;
    }

    Ok(Some(DecodedAsset::new(
        DecodeFacts {
            channels: header.channels,
            sample_rate: header.sample_rate,
            pcm_format: header.pcm_format,
            declared_bit_depth: (!header.pcm_format.is_float()).then_some(header.bits_per_sample),
            declared_frames: Some(header.frames),
            encoder_delay_frames: None,
            encoder_padding_frames: None,
            duration: outcome,
            tags: header.tags,
        },
        samples,
    )))
}

/// 单遍直接从标准整数 RIFF/WAVE 字节提取声道 0（避免立体声先解全声道再拷贝丢弃）。
fn try_decode_fast_wav_mono_ch0(
    bytes: &[u8],
    options: &DecodeOptions,
) -> DecodeResult<Option<MonoSample>> {
    let Some(header) = parse_fast_wav_header(bytes) else {
        return Ok(None);
    };
    if header.pcm_format.is_float() {
        // 浮点路径需检查全部声道的 NaN/Inf，走全声道快速路径后取声道 0。
        let Some(asset) = try_decode_fast_wav_bytes(bytes, options)? else {
            return Ok(None);
        };
        return Ok(Some(extract_mono_ch0(asset)));
    }
    let _total_samples = check_fast_wav_budget(&header, options)?;
    let frames = usize::try_from(header.frames).map_err(|_| DecodeError::InconsistentLayout {
        detail: "decoded frame count overflowed usize".to_owned(),
    })?;
    let mut pcm: Vec<f32> = Vec::new();
    pcm.try_reserve_exact(frames).map_err(|_| {
        DecodeError::Budget(LimitViolation::AllocationRefused {
            samples: header.frames,
        })
    })?;

    let align = usize::from(header.block_align);
    match header.pcm_format {
        PcmFormat::S16 => {
            const SCALE: f32 = 1.0 / 32_768.0;
            for data in &header.data {
                match align {
                    2 => pcm.extend(
                        data.as_chunks::<2>()
                            .0
                            .iter()
                            .map(|&b| f32::from(i16::from_le_bytes(b)) * SCALE),
                    ),
                    4 => pcm.extend(
                        data.as_chunks::<4>()
                            .0
                            .iter()
                            .map(|&[b0, b1, ..]| f32::from(i16::from_le_bytes([b0, b1])) * SCALE),
                    ),
                    _ => {
                        pcm.extend(data.chunks_exact(align).map(|frame| {
                            f32::from(i16::from_le_bytes([frame[0], frame[1]])) * SCALE
                        }))
                    }
                }
            }
        }
        PcmFormat::S24 => {
            const SCALE: f32 = 1.0 / 8_388_608.0;
            for data in &header.data {
                match align {
                    3 => pcm.extend(data.as_chunks::<3>().0.iter().map(|&[b0, b1, b2]| {
                        let s = i32::from_le_bytes([0, b0, b1, b2]) >> 8;
                        (s as f32) * SCALE
                    })),
                    6 => pcm.extend(data.as_chunks::<6>().0.iter().map(|&[b0, b1, b2, ..]| {
                        let s = i32::from_le_bytes([0, b0, b1, b2]) >> 8;
                        (s as f32) * SCALE
                    })),
                    _ => pcm.extend(data.chunks_exact(align).map(|frame| {
                        let s = i32::from_le_bytes([0, frame[0], frame[1], frame[2]]) >> 8;
                        (s as f32) * SCALE
                    })),
                }
            }
        }
        PcmFormat::S32 => {
            const SCALE: f32 = 1.0 / 2_147_483_648.0;
            for data in &header.data {
                match align {
                    4 => pcm.extend(
                        data.as_chunks::<4>()
                            .0
                            .iter()
                            .map(|&b| (i32::from_le_bytes(b) as f32) * SCALE),
                    ),
                    8 => pcm.extend(data.as_chunks::<8>().0.iter().map(|&[b0, b1, b2, b3, ..]| {
                        (i32::from_le_bytes([b0, b1, b2, b3]) as f32) * SCALE
                    })),
                    _ => pcm.extend(data.chunks_exact(align).map(|frame| {
                        (i32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as f32)
                            * SCALE
                    })),
                }
            }
        }
        _ => return Ok(None),
    }

    Ok(Some(MonoSample {
        pcm,
        sample_hz: header.sample_rate,
        channels: header.channels.max(1),
    }))
}

/// 单遍完成 RIFF/WAVE `fmt ` 溢出预检与 `smpl`/`LIST/INFO` 标签读取（合并原两遍扫描）。
fn precheck_and_read_riff_metadata(source: &mut dyn MediaSource) -> DecodeResult<DecodeTags> {
    if !source.is_seekable() {
        return Ok(DecodeTags::default());
    }
    #[allow(clippy::seek_from_current)]
    let Ok(start) = source.seek(SeekFrom::Current(0)) else {
        return Ok(DecodeTags::default());
    };
    let outcome = scan_riff_fmt_and_metadata(source);
    source.seek(SeekFrom::Start(start))?;
    outcome
}

/// [`precheck_and_read_riff_metadata`] 的单遍扫描主体。
fn scan_riff_fmt_and_metadata(source: &mut dyn MediaSource) -> DecodeResult<DecodeTags> {
    let mut header = [0u8; 12];
    if source.read_exact(&mut header).is_err() {
        return Ok(DecodeTags::default());
    }
    if header[0..4] != b"RIFF"[..] || header[8..12] != b"WAVE"[..] {
        return Ok(DecodeTags::default());
    }
    let riff_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if riff_len < 4 {
        return Ok(DecodeTags::default());
    }
    let parent_len = if riff_len == u32::MAX {
        None
    } else {
        Some(u64::from(riff_len) - 4)
    };

    let mut tags = DecodeTags::default();
    let mut saw_fmt = false;
    let mut consumed: u64 = 0;
    for _ in 0..RIFF_PRECHECK_MAX_CHUNKS {
        if parent_len.is_some_and(|limit| consumed >= limit) {
            return Ok(tags);
        }
        if consumed & 1 == 1 {
            let mut pad = [0u8; 1];
            if source.read_exact(&mut pad).is_err() {
                return Ok(tags);
            }
            consumed += 1;
        }
        if parent_len.is_some_and(|limit| consumed + 8 > limit) {
            return Ok(tags);
        }
        let mut chunk = [0u8; 8];
        if source.read_exact(&mut chunk).is_err() {
            return Ok(tags);
        }
        consumed += 8;
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let size_u64 = u64::from(size);
        let tag = &chunk[0..4];
        if tag == b"fmt " && !saw_fmt {
            saw_fmt = true;
            let mut body = [0u8; 16];
            if source.read_exact(&mut body).is_err() {
                return Ok(tags);
            }
            let mut read_bytes = 16u64;
            let format_tag = u16::from_le_bytes([body[0], body[1]]);
            let num_channels = u16::from_le_bytes([body[2], body[3]]);
            let bits_per_sample = u16::from_le_bytes([body[14], body[15]]);
            if format_tag == WAVE_FORMAT_PCM {
                let bytes_per_sample = match bits_per_sample {
                    8 | 16 | 24 | 32 => u32::from(bits_per_sample / 8),
                    _ => 0,
                };
                if bytes_per_sample > 0
                    && u32::from(num_channels) * bytes_per_sample > u32::from(u16::MAX)
                {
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
                if size >= 40 {
                    read_bytes = 40;
                }
            }
            let remaining = size_u64.saturating_sub(read_bytes);
            let skip = remaining.saturating_add(size_u64 & 1);
            consumed = consumed
                .saturating_add(size_u64)
                .saturating_add(size_u64 & 1);
            let advance = i64::try_from(skip).unwrap_or(i64::MAX);
            if advance > 0 && source.seek(SeekFrom::Current(advance)).is_err() {
                return Ok(tags);
            }
        } else if tag == b"smpl" {
            let Ok(take) = usize::try_from(size_u64.min(1024)) else {
                return Ok(tags);
            };
            let mut payload = vec![0u8; take];
            if source.read_exact(&mut payload).is_err() {
                return Ok(tags);
            }
            if let Some((start, end)) = parse_smpl_loop(&payload) {
                tags.loop_start_frames = Some(start);
                tags.loop_end_frames = Some(end);
            }
            let remaining = size_u64.saturating_sub(take as u64);
            let skip = remaining.saturating_add(size_u64 & 1);
            consumed = consumed
                .saturating_add(size_u64)
                .saturating_add(size_u64 & 1);
            let advance = i64::try_from(skip).unwrap_or(i64::MAX);
            if advance > 0 && source.seek(SeekFrom::Current(advance)).is_err() {
                return Ok(tags);
            }
        } else if tag == b"LIST" {
            let Ok(take) = usize::try_from(size_u64.min(4096)) else {
                return Ok(tags);
            };
            let mut payload = vec![0u8; take];
            if source.read_exact(&mut payload).is_err() {
                return Ok(tags);
            }
            parse_riff_info_tags(&payload, &mut tags);
            let remaining = size_u64.saturating_sub(take as u64);
            let skip = remaining.saturating_add(size_u64 & 1);
            consumed = consumed
                .saturating_add(size_u64)
                .saturating_add(size_u64 & 1);
            let advance = i64::try_from(skip).unwrap_or(i64::MAX);
            if advance > 0 && source.seek(SeekFrom::Current(advance)).is_err() {
                return Ok(tags);
            }
        } else {
            let skip = size_u64.saturating_add(size_u64 & 1);
            consumed = consumed.saturating_add(skip);
            let advance = i64::try_from(skip).unwrap_or(i64::MAX);
            if source.seek(SeekFrom::Current(advance)).is_err() {
                return Ok(tags);
            }
        }
    }
    if !saw_fmt {
        return Err(DecodeError::Malformed {
            detail: format!(
                "RIFF/WAVE has more than {RIFF_PRECHECK_MAX_CHUNKS} chunks before its fmt chunk; \
                 refusing to hand the file to the parser"
            ),
        });
    }
    Ok(tags)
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
