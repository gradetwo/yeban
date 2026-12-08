//! symphonia 解码前端：把任意支持的输入变成 [`DecodedAsset`]。
//!
//! ## 支持的格式（**明确清单**，见 `Cargo.toml` 的 feature 列表与 notes §3）
//!
//! | 容器 | symphonia feature | 是否启用 | 依据 |
//! | :--- | :--- | :--- | :--- |
//! | RIFF/WAVE | `wav` | ✅ | `ROAD-M-1-004` 点名的标准 PCM WAV |
//! | FLAC (native) | `flac` | ✅ | `ROAD-M-1-004` 点名的 FLAC |
//! | OGG | `ogg` | ✅ | symphonia 上游默认集里的开放标准容器 |
//! | Matroska/WebM | `mkv` | ❌ | 视频容器；缩小不可信输入的解析面 |
//! | AIFF | `aiff` | ❌ | 上游默认关闭，规范未点名 |
//! | CAF / ISO-MP4 | `caf` / `isomp4` | ❌ | 上游默认关闭，规范未点名 |
//! | MP1/MP2/MP3 | `mp3` / `mpa` | ❌ | 有损且需要额外 feature，规范未点名 |
//! | AAC-LC / ALAC | `aac` / `alac` | ❌ | 上游默认关闭，规范未点名 |
//!
//! 编解码器：`pcm` / `adpcm` / `flac` / `vorbis` 已启用；元数据读取器
//! `ape` / `id3v1` / `id3v2` 保持与上游默认集一致。
//! **SIMD 优化 feature（`opt-simd-*`）一律不启用**：它会拉入 `rustfft`，并让
//! 解码路径依赖运行时 CPU 探测 —— 后者与 [ARCH-DET-001] 的 L1/L2 确定性目标相悖。
//!
//! ## 边界（[ARCH-TOP-002] / [ARCH-RT-001]）
//!
//! 本模块**只**在后台线程/池里被调用。它按设计会分配、会做阻塞式文件 I/O —— 这正是
//! 它不能出现在 cpal 实时回调路径上的原因。实时线程只读已经就绪的
//! [`DecodedAsset`]（不可变资产），不做解码、不做重采样。
//!
//! ## 不可信字节的两条"内容级"拒绝
//!
//! 除了尺寸/布局闸门，本模块还拒绝两类**内容**本身不可信的输入：
//!
//! 1. 会让上游 RIFF 解析器整型溢出的 `fmt ` 声明（见 [`precheck_riff_wave_fmt`]）；
//! 2. **浮点容器里的非有限样本（NaN / ±∞）** —— IEEE float 的 `data` 块体是任意字节，
//!    而含 NaN 的资产会毒化整条混音总线，下游没有任何一处能把它变回有限值。判据
//!    `tests::a_float_container_with_non_finite_samples_is_refused`。整型格式不可能
//!    产出非有限值，因此这一条只对浮点容器付出一次扫描的代价。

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
///
/// 资源上限**不再**是散落在常量里的写死数字：全部收进 [`PcmBudget`]（`HD-24`）。
/// 调用方可以只改 `.budget` 一项来收紧/放宽，其余严格度旋钮保持默认。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeOptions {
    /// 全部资源上限（输入字节 / PCM 字节 / 声道数 / 采样率 / 时长）。
    ///
    /// 默认 [`PcmBudget::default`]：96 kHz 立体声 3 小时（= 96 kHz 8 声道 45 分钟）
    /// 的 PCM 预算，推导依据见 [`limits`] 的模块文档。
    pub budget: PcmBudget,
    /// 声明帧数与解出帧数允许的**基线**差。默认
    /// [`limits::DURATION_TOLERANCE_FRAMES`]（0）；容器上报 `Track::delay`/`padding`
    /// 时，生效容差会自动抬到 `delay + padding + 1`（`duration::effective_tolerance`）。
    pub duration_tolerance_frames: u64,
    /// 是否把声明/解出的不一致当成**错误**（而不是只记进元数据）。
    ///
    /// 默认 `true`：时长是资产元数据的一部分，猜出来的时长会一路传到卷帘视口与
    /// 剪辑边界。把它设成 `false` 只有一个正当用途 —— 让调用方先看清双方数字。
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
///
/// 先看文件长度是否在预算内（**在打开/解码之前**），再用 `File` 直接流式解码，
/// 因此不会把整个文件读进内存。
///
/// # Errors
///
/// 见 [`DecodeError`]：I/O、格式不支持、畸形流、超预算、声明时长不一致等。
pub fn decode_path(path: &Path, options: &DecodeOptions) -> DecodeResult<DecodedAsset> {
    let len = std::fs::metadata(path)?.len();
    limits::check_input_len(len, &options.budget)?;
    let file = File::open(path)?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    decode_source(Box::new(file), &hint, options)
}

/// 只读**容器/编解码文件头**的探针（不解码任何帧）。
///
/// 走与 [`decode_path`] **同一套**格式判定：输入字节闸门、RIFF `fmt ` 预检、
/// `symphonia` probe、默认音频轨与 `make_audio_decoder`。区别只在返回前不调用
/// `fill` / `next_packet`，因此不产生 PCM、不占样本帧预算。绑定预检用它判断
/// "这个非 WAV 样本是不是本构建认得的格式"。
///
/// PCM 字节与时长预算在这里刻意放开：本探针只看文件头；真正的 `decode_path`
/// 仍按调用方预算判它们。声道结构上限仍是本 crate 的 1/2 声道约定。
///
/// # Errors
///
/// 与 [`decode_path`] 的**文件头**部分同：I/O、输入字节上限、容器/编解码器不支持、
/// 缺音频轨/缺参数、声道 >2、采样率或布局触发布局闸门。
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
///
/// 存在的理由（`#223`）：`yeban_app` 与 `yeban_mcp` 各自的 SFZ 读取器都要把
/// [`DecodedAsset::samples`]（**交织**样本）折成「声道 0 ＋ 文件自身采样率」。
/// 两边若各写一遍 `step_by(channels)`，任何一处改动都会让另一处静默漂移。
/// 折法、采样率口径与 `describe` 文案因此收在这一个地方。
///
/// ⚠ 取声道 0 而不是下混：本仓的 SFZ 播放按单声道叠加，⛔ 不自己发明下混规则
/// （与既有的 WAV 腿 `read_plain_wav_mono_f32` 的 `step_by(channels)` 同一口径）。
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
    ///
    /// 与 `yeban-render::wav::read_plain_wav_mono_f32` 的 `describe` 串一字不差
    /// ⇒ 响应里的 `sampleSource` / `sampleFileState` 不因容器不同而变形。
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
///
/// `yeban-mcp::domain::sfz` 的非 WAV 腿直接调它（`#223` 之前 MCP 只认 PCM WAV）。
/// `yeban-app::sfz_load` 的非 WAV 腿仍是 `decode_path` ＋ 就地 `step_by(channels)` ——
/// 折法、采样率口径与 `describe` 文案与这里**逐字相同**，但那处代码本单**没有改动**
/// （只改 `yeban-mcp` 需要的面；app 的同等迁移留给它自己的下一次改动）。
///
/// ⛔ 本函数**不**做重采样：采样率原样上报，由调用方用既有的播放速率口径换算
/// （与 WAV 腿从来就是同一条口径）。
///
/// # Errors
///
/// 同 [`decode_path`]：I/O、格式不支持、畸形流、超预算、声明时长不一致等。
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
///
/// # Errors
///
/// 同 [`decode_path`]。
pub fn decode_bytes(bytes: &[u8], options: &DecodeOptions) -> DecodeResult<DecodedAsset> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    limits::check_input_len(len, &options.budget)?;
    decode_source(Box::new(Cursor::new(bytes)), &Hint::new(), options)
}

/// 解码任意 `Read + Seek` 输入。
///
/// symphonia 只为 `File` 与 `Cursor<_>` 提供 `MediaSource` 实现，因此任意 reader 会被
/// 包进 [`MeasuredSource`]：它在构造时量出流长度（供容器解析"总帧数/总字节数"），
/// 并原样转发 `read`/`seek`。
///
/// # Errors
///
/// 同 [`decode_path`]；reader 自身的 I/O 失败也会原样上报。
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
///
/// 媒体级标签先读，单轨标签只补空缺；空串按"没有名字"处理（⛔ 不把空串当标题）。
/// 读取失败或没有 revision ⇒ 全 `None`：标签是可选元数据，缺失不改变可播放性。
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
///
/// 为什么不能全交给上游：`symphonia-format-riff` 把 `LIST/INFO` 解析进一个局部
/// `MetadataLog`，但 `WavReader::try_new` 返回时用的是
/// `opts.external_data.metadata.unwrap_or_default()`，那份局部 log **没有接上**
/// （上游 0.6.1 `wave/mod.rs:97` 与 `:173`）⇒ WAV 的 `INAM`/`IART` 在
/// `reader.metadata()` 里看不到。本函数按同一布局自己扫一遍；FLAC/OGG 仍走上游
/// 的注释块（`read_decode_tags`），两边在调用点合并。
///
/// 口径：只认 `RIFF`、取第 0 条 loop、`dwEnd` 含端点所以 +1；`smpl` 缺失/损坏/
/// 非 RIFF ⇒ `None`。只扫块头，遇到大块 seek 跳过；扫描后把游标还给起点，
/// 否则后续 probe 会把文件当空流。块扫描预算沿用 [`RIFF_PRECHECK_MAX_CHUNKS`]。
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
            // EOF 是正常结束：前面的标签/循环点已经拿到，不能把整份结果丢掉。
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
    // 扫描失败也不能把游标留在文件中间：probe 从调用方给的位置开始读。
    source.seek(SeekFrom::Start(start)).ok();
    outcome.unwrap_or_default()
}

/// `LIST/INFO` 块 payload → 标题/艺术家（只补空缺，不覆盖已有标准标签）。
///
/// 子块布局与 RIFF 相同：4 字节 ID、u32 LE 长度、值、奇数长度补 1 字节。
/// 值按 UTF-8 解码（非法字节用替换字符保底，⛔ 不 panic）；末尾的 NUL 去掉。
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
///
/// 布局：偏移 28 是 `dwNumSampleLoops`，第 0 条 loop 的 `dwStart` 在 44、
/// `dwEnd`（含）在 48。`dwEnd == u32::MAX` 时饱和到 `u64`，不溢出。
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
///
/// ## 为什么要从 [`decode_source`] 里抽出它
///
/// [`decode_source`] 是"整段"入口：它把全部样本累进一个 `Vec` 再交出
/// [`DecodedAsset`]。磁盘线程不能走这条路 —— 一个 10 分钟的 FLAC 整段解码
/// 就是几百 MB 常驻。`StreamingDecoder` 是同一套判定（预检、probe、选轨、
/// 布局锁、逐包时长闸门、坏包跳过计 idle、浮点非有限检查）的**逐包形态**：
/// 调用方反复调 [`StreamingDecoder::fill`]，每次拿走若干**整帧**，
///
/// ## 与整段路径的判定对照（⛔ 不偷工）
///
/// - 预检（`precheck_riff_wave_fmt`）、输入字节闸门、时长预检、布局锁、逐包
///   时长闸门、坏包跳过计 idle、硬错直返、浮点非有限检查（带全局帧偏移）：
///   **全部**与 [`decode_source`] 改前同一套代码逐字搬运，只是"追加进大向量"
///   换成了"写进调用方的 `out`／余量缓冲"。
/// - 唯一**不**搬的判定：整段累积向量的 PCM 字节预算（`PcmBudgetExceeded`）。
///   理由：流式没有累积向量，内存由调用方的环／缓冲界定；这道预算仍由
///   [`decode_source`] 的排空循环执行（排空时它重新累积，因此整段入口的
///   预算语义不变）。流式调用方（磁盘线程）不执行它 —— 磁盘线程的内存
///   上界是环容量，不是"已解出的资产大小"。
/// - 同样**不**搬的收尾：`EmptyStream`（0 帧）、终检 `check_layout`、时长对账
///   `duration::reconcile`。流式在 EOF 时只报"已播完"（`fill` 返回 0 且
///   [`StreamingDecoder::is_finished`] 为真）；0 帧资产的拒绝是整段入口的
///   资产级语义，不属于播放路径。时长对账（声明与实测不符）同样是资产级
///   校验：流式播"解出来的东西"，不因声明时长不符而拒播。
/// - 编码器 delay／padding **不修剪**（与整段路径一致：只记入
///   [`DecodeFacts`]，不剪 PCM）⇒ 流式与整段播出的样本序列天然一致。
///
/// ## `fill` 的契约
///
/// - `out` 是**交错**样本缓冲；返回**帧数**（不是样本数），只写整帧
///   （`out.len() / channels` 帧封顶，余数帧暂存余量缓冲，下次先排空）。
/// - 返回 0 有两种意思，用 [`StreamingDecoder::is_finished`] 区分：真 EOF
///   （已播完）与"out 连一帧都装不下"（调用方须换更大的 `out` 重调；
///   磁盘线程与 [`decode_source`] 的排空都用 32 KiB 缓冲，恒能推进）。
/// - 声道数／采样率在首包解出前未知：[`StreamingDecoder::channels`] 在
///   首包前返回 `None`，调用方须在首个 `fill` 返回帧数 > 0 后再读它
///   （磁盘线程的环是单声道折叠，折叠步长就取这个值）。
/// - 中途硬错（`fill` 返回 `Err`）后解码器不再可用：调用方按"声部失败"
///   处理（恒静音＋已播完），与整段入口"整段失败"同类，只是已播出的
///   部分不再收回 —— 这是流式用有界内存换来的固有语义，⛔ 不是 bug。
/// - 本结构只在**磁盘线程**（单线程串行）里用：`fill` 内部复用包缓冲与
///   余量缓冲，⛔ 不跨线程共享、⛔ 不进音频回调。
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
    /// 已交出的前缀）。⛔ 不用每次 `drain(..n)` 从头部搬移剩余样本——那会让
    /// 小缓冲反复 `fill` 退化成 O(N²)；改为推进游标，消费到一半时才压缩一次，
    /// 均摊 O(1)。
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
    /// 搭建段同一套：不可回退源先 slurp、输入字节闸门、RIFF 预检、probe、
    /// 选轨、解码器、时长预检）。
    pub fn open_source(
        mut source: Box<dyn MediaSource + 's>,
        hint: &Hint,
        options: &DecodeOptions,
    ) -> DecodeResult<Self> {
        // 预检与 symphonia 的解封装都要"先读一段、再从头读一遍"（[`precheck_riff_wave_fmt`]
        // 扫完块头会把游标还给起点）。对**不可回退**的源，旧实现的选择是"预检直接放弃"
        // （`!is_seekable` ⇒ `Ok(())`），于是上游那两处未检查算术完全不受本条闸门约束。
        //
        // 2026-10-09 实测：那个 fail-open 是**可达**的，而且不是"理论上的第三方源" ——
        // symphonia 的 `impl MediaSource for std::fs::File` 把 `is_seekable()` 定义为
        // `metadata().is_file()`，所以一条 **FIFO** 路径（`decode_path` / `import_path` 收
        // 路径，`metadata().len()` 为 0 因而输入字节闸门放行）就落在这条分支上：
        //   · 合法 WAV（44 字节）经不可回退源 ⇒ `Ok(frames=2)`（**今天能解**）；
        //   · 33 声道 `WAVE_FORMAT_EXTENSIBLE` 经不可回退源 ⇒ panic（`wave/chunks.rs` 690）；
        //   · 32769 声道 tag 1 经不可回退源 ⇒ panic（`wave/chunks.rs` 100）。
        // 因此这里不能 fail closed（那是对第一行能力的真实回归），改为把输入读进内存：
        // 读完之后源就是可回退的，预检与解封装都恢复原状，而且这条路径**第一次**受输入字节
        // 预算约束（此前它绕过了 [`limits::check_input_len`]）。
        //
        // 代价（诚实声明）：不可回退的源的峰值内存多了**一份输入容器字节**，上限是预算里的
        // `max_input_bytes`。可回退的源（本 crate 的三个入口都是）一个字节都不多读。
        let mut source: Box<dyn MediaSource + 's> = if source.is_seekable() {
            source
        } else {
            let bytes = slurp_unseekable(&mut *source, options.budget.max_input_bytes)?;
            Box::new(Cursor::new(bytes))
        };
        // 第五道闸门（输入容器字节）：**取到源之后**在这里判一次 —— 对可回退的源，这是它
        // 唯一的一次判定（`decode_source` 是公共入口，直接调用它的调用方不经过
        // [`decode_path`] / [`decode_bytes`] / [`decode_reader`] 的那三次预检）。少了这一判，
        // 同一份 52 字节的 WAV 经 `decode_bytes` 会被 [`LimitViolation::InputTooLarge`] 挡下、
        // 经 `decode_source` 却能解出资产（实测读数见判据
        // `a_seekable_source_obeys_the_input_byte_budget_through_decode_source`）。
        // `byte_len()` 是可选能力（管道常常报 `None`），因此这里只判"报得出长度的源"；
        // 不可回退的源由 [`slurp_unseekable`] **边读边判**，本行对它是恒真的重复判定
        // （slurp 之后是 `Cursor`，它报的长度已经在上限之内）。
        if let Some(len) = source.byte_len() {
            limits::check_input_len(len, &options.budget)?;
        }
        // 先读 RIFF 的可选元数据（`smpl` loop 与 `LIST/INFO` 标签）再走预检：两者都只扫
        // 块头并把游标还给起点。缺失/损坏不改变可播放性；元数据因此只进事实，不参与解码裁决。
        let riff_tags = read_riff_metadata(&mut *source);
        // 上游的 RIFF/WAVE 解析器有两处畸形声明会整型溢出并 panic（`u16` 乘法与 `u32` 移位）。
        // 本 crate 的契约是"不可信输入只返回 DecodeError"，而我们不能改上游，因此在探测之前
        // 先把 `fmt ` 块走一遍。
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
        // 时长闸门在开始解码之前**按声明**判一次（畸形文件常在头里就声称几小时）。传
        // `channels = 1` 是有意的 —— 这一层只判"每声道帧数 × 4 字节"是否超预算，
        // 声道数还不知道（要等第一个解码缓冲），因此不会在这里误判声道相关的分支。
        // 时长闸门与声道数无关（`frames / sample_rate`），因此在这里判它是准确的。
        //
        // ⚠ 只判这一层是不够的：`declared_frames` 可以是 `None`（FLAC 的
        // `STREAMINFO.total_samples == 0` 就是"未知"的规范写法，实测读数见判据
        // `the_duration_gate_fires_on_undeclared_frames_while_decoding`）。那种输入会
        // 绕过上面这次预检，而**下面那个循环只按字节预算逐包判** —— 于是"6 小时"这道闸门
        // 在整段解码期间不生效，峰值缓冲由 `max_pcm_bytes` 而不是时长预算决定（8 kHz
        // 单声道下字节预算允许约 75 小时，是时长上界的 12.6×）。这正是
        // `docs/ledger/decode-limits-notes.md` §2.2 说的"低采样率 × 少声道：字节便宜、
        // 时间昂贵"那一格，只是它当时假设声明帧数总是存在。因此循环里用**同一条**公式
        // （[`PcmBudget::max_duration_frames`]）逐包判它。
        //
        // ⚠ 同一处注释里的另一半：这道预检**不能**挂在 `if let Some(frames) = declared_frames`
        // 下面。`declared_frames == None` 时那一次跳过会把"采样率是 0"的声明原样放进循环，
        // 而循环的时长闸门要拿 `projected_frames / sample_rate` 去组错误文案 —— 0 Hz 下
        // `max_duration_frames` 恒为 0，于是**第一个**非空包就进错误分支，撞上那次除零
        // （实测读数 `attempt to divide by zero`，判据
        // `a_zero_sample_rate_stream_is_refused_not_a_panic`）。0 Hz 是可达的：WAV 的
        // `fmt ` 把 `sampleRate` 原样交上来、`data` 块声明 `0xFFFF_FFFF` 又让帧数变成
        // "未知"。因此这里无条件判一次，`unwrap_or(0)` 只把"未知帧数"折算成 0 帧 ——
        // 时长与 PCM 字节两道闸门对 0 帧恒真，采样率与声道数两道照常生效。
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
    /// 后缀 hint、[`Self::open_source`]）。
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
    /// 只在 `pending_frames > 0` 时调用。
    fn compact_pending(&mut self) {
        if self.pending_start >= self.pending.len() / 2 {
            self.pending.drain(..self.pending_start);
            self.pending_start = 0;
        }
    }

    /// 往 `out` 里写整帧交错样本，返回写出的**帧数**。
    ///
    /// 详见本结构文档的 `fill` 契约。`out` 须能装下至少一帧
    /// （`out.len() >= channels`），否则返回 0 且 `is_finished()` 为假，
    /// 调用方须换更大的缓冲重调。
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
            // 余量排空：整段释放，游标归零（下一包从空缓冲重新追加）。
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
    ///
    /// 本函数是 [`decode_source`] 改前循环体的逐字搬运：布局锁、逐包时长闸门、
    /// 坏包跳过计 idle、浮点非有限检查（全局帧偏移 = 本包之前已解帧数 × 声道数，
    /// 与改前 `samples.len()` 之前缀同一数值）。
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
///
/// 这是所有入口的公共下游；`hint` 用于给探测器一点容器线索（可为空）。
///
/// 这里**显式写出 `'s`**，不让 `Box<dyn MediaSource>` 落到类型默认的 `'static`：
/// 内存入口传进来的是 `Cursor<&[u8]>`，它借用调用方的切片，不可能是 `'static`。
///
/// **不可回退的源**（`is_seekable() == false`）会先被整份读进内存，再当成可回退的源
/// 解码。理由与代价见下面的注释；上限就是调用方的 [`PcmBudget::max_input_bytes`]。
///
/// 第五道闸门（输入容器字节）由本函数**自己**对每个源判一次：凡是 [`MediaSource::byte_len`]
/// 报得出长度的源，超预算都在探测之前返回 [`LimitViolation::InputTooLarge`]。
/// [`decode_path`] / [`decode_bytes`] / [`decode_reader`] 在调用本函数之前已经对同一个数字
/// 判过一次（因此对它们是一个恒真的重复判定），但本函数是**公共**入口 ——
/// 直接调用它的调用方不会经过那三次预检。
///
/// # Errors
///
/// 见 [`DecodeError`]。
pub fn decode_source<'s>(
    source: Box<dyn MediaSource + 's>,
    hint: &Hint,
    options: &DecodeOptions,
) -> DecodeResult<DecodedAsset> {
    let mut decoder = StreamingDecoder::open_source(source, hint, options)?;
    let sample_budget = options.budget.interleaved_samples_limit();
    let mut samples: Vec<f32> = Vec::new();
    // 排空缓冲：32 KiB 交错样本。布局闸门保证声道数 ≤ max_channels（远小于
    // 32 KiB），因此 `fill` 在这里恒能推进；预算检查仍在每次追加前做，
    // 只是粒度从"包"放宽到"排空块"（包小于块时数值与改前一致；包横跨块
    // 边界且预算落在缝里时，报错的 `samples` 取块边界值而非包边界值 ——
    // 唯一钉住数值的判据用的是 64 样本小夹具，不受影响）。
    let mut chunk = vec![0.0_f32; 32_768];
    loop {
        let frames = decoder.fill(&mut chunk)?;
        if frames == 0 {
            break;
        }
        let channels = decoder.channels().ok_or(DecodeError::EmptyStream)?;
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
        samples.extend_from_slice(&chunk[..total]);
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
///
/// 语义：这是**预算**，不是"超过就放行"。预算用尽仍未找到 `fmt ` 时，
/// [`scan_riff_for_fmt`] **保守拒绝**该文件 —— 预算的存在理由就是"不能再往下走"，
/// 而把没看过的字节交给上游解析器，等于把 [`precheck_riff_wave_fmt`] 要挡的那次
/// `u16` 溢出乘法重新暴露出来。代价写在 [`precheck_riff_wave_fmt`] 的文档里。
const RIFF_PRECHECK_MAX_CHUNKS: u32 = 4_096;

/// RIFF/WAVE 的 `fmt ` 块里 `WAVE_FORMAT_PCM` 的格式标签（`wFormatTag = 0x0001`）。
///
/// 上游那次 `num_channels * (bits_per_sample / 8)` 的 `u16` 乘法只有本标签会走到。
const WAVE_FORMAT_PCM: u16 = 0x0001;

/// [`slurp_unseekable`] 一次从源里读入的字节数：64 KiB。
///
/// 与 [`crate::asset`] 的摘要缓冲同一个量级：决定的是 **I/O 次数**，与被读的容器长度无关。
const SLURP_CHUNK_BYTES: usize = 64 * 1024;

/// RIFF/WAVE 的 `fmt ` 块里 `WAVE_FORMAT_EXTENSIBLE` 的格式标签（`wFormatTag = 0xFFFE`）。
///
/// 单独命名，是因为这个标签有**自己的**一处上游未检查算术：`read_ext_fmt` 之后调用
/// `fix_wave_channel_mask`，其中 `1u32 << (num_channels - channel_mask.count_ones())` 在
/// 差值达到 32 时移位溢出（现位于 `wave/chunks.rs` 第 690 行）。tag 1 的那次 `u16` 乘法
/// 与它是**两个**不同的落点，因此必须分开判。
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// `fmt ` 块里 `WAVE_FORMAT_EXTENSIBLE` 的 `sub_format_guid`：会用**声道掩码**定位声道的
/// 四个取值。
///
/// 上游 `read_ext_fmt` 只对这四个 GUID 调用 `fix_wave_channel_mask`（也就是唯一会移位
/// 溢出的地方）；另外两个 Ambisonic GUID 走 `map_amb_channel_count`（无移位），其余 GUID
/// 直接 `unsupported_error`。这四个常量因此必须是**逐字节**正确的：认错一个方向就会
/// 要么漏判（放行 ⇒ 上游 panic），要么误拒（Ambisonic 文件被当成掩码文件）。
/// 漏判那一侧由判据
/// `a_wave_extensible_fmt_that_shift_overflows_is_refused_not_a_panic` 逐个 GUID 钉住
/// （四个 GUID 各要被拒一次）；误拒那一侧由
/// `the_extensible_gate_refuses_only_the_shape_that_really_shifts_over` 的 Ambisonic 与
/// 未知 GUID 用例钉住。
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

/// `KSDATAFORMAT_SUBTYPE_AMBISONIC_B_FORMAT_PCM`：**不**走声道掩码那条路（无移位）。
///
/// 只出现在判据里：本闸门对它与"未知 GUID"是同一个结论，因此非测试代码不认它（见
/// [`reaches_the_wave_channel_mask_fix`] 的文档）。判据把它写出来，是为了钉住"闸门认的
/// 那四个 GUID 与 Ambisonic 不是同一份字节"。
#[cfg(test)]
const WAVE_SUBTYPE_AMBISONIC_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x21, 0x07, 0xd3, 0x11, 0x86, 0x44, 0xc8, 0xc1, 0xca, 0x00, 0x00, 0x00,
];

/// `KSDATAFORMAT_SUBTYPE_AMBISONIC_B_FORMAT_IEEE_FLOAT`：**不**走声道掩码那条路。
#[cfg(test)]
const WAVE_SUBTYPE_AMBISONIC_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x21, 0x07, 0xd3, 0x11, 0x86, 0x44, 0xc8, 0xc1, 0xca, 0x00, 0x00, 0x00,
];

/// 在探测之前拒掉会让上游 RIFF 解析器整型溢出的 `fmt ` 声明。
///
/// 上游事实（逐行读源码得到；本 crate **不能**修改上游）——**两处**未检查算术：
///
/// 1. `symphonia-format-riff-0.6.1/src/wave/chunks.rs:100`
///    `let expected_block_align = num_channels * (bits_per_sample / 8);`
///    两个操作数都是 `u16`。乘积大于 `u16::MAX` 时，debug 与 release 都会 panic ——
///    根 `Cargo.toml` 的 `[profile.release] overflow-checks = true` 让它在生产构建里也炸。
///    那次乘法只有**一个**调用点：`WAVE_FORMAT_PCM`（tag `0x0001`，同文件 `chunks.rs:438-440`）。
///    复现基线：44 字节 WAV 头 + 2 个 16-bit 样本（共 48 字节），`num_channels = 32769` ⇒
///    `32769 × 2 = 65538 > 65535`。
/// 2. `fix_wave_channel_mask`（同文件第 682 行起）的 `1u32 << channel_diff`（第 690 行）：
///    tag `0xFFFE`（`WAVE_FORMAT_EXTENSIBLE`）走 `read_ext_fmt` 之后调用它，
///    `num_channels - channel_mask.count_ones() >= 32` 即移位溢出。这条与第 1 条**不是**
///    同一个落点：tag 1 的那次 `u16` 乘法挡不住它。复现基线：**134 字节**、
///    `fmt ` 声明 40 字节、`num_channels = 33`、`channel_mask = 0`、PCM 子格式 GUID ⇒
///    `attempt to shift left with overflow`。判据与读数见
///    `decode::tests::a_wave_extensible_fmt_that_shift_overflows_is_refused_not_a_panic`。
///
/// 这道闸门是**只拒**的：它只在"上游确实会执行那次乘法/移位"时报错。上游能正常解析的文件
/// 一个都不会被它拒掉 —— **唯一**的例外是块数超过 [`RIFF_PRECHECK_MAX_CHUNKS`] 的文件
/// （那种文件的块结构已经不可信，宁可立刻报错也不放行；见 [`scan_riff_for_fmt`]）。
/// 扫描不到 `fmt ` 块时它什么都不做，把判定留给探测器。
///
/// ⚠ 2026-10-09 实测更正：改建前这里的扫描**算错过前进量**，于是本闸门在
/// "`fmt ` 前面有非零长度块"的布局上完全失效（放行 ⇒ 上游 panic）。反例与读数见
/// `decode::tests::a_wave_fmt_behind_other_chunks_is_refused_not_a_panic`。
fn precheck_riff_wave_fmt(source: &mut dyn MediaSource) -> DecodeResult<()> {
    if !source.is_seekable() {
        return Ok(());
    }
    // `MediaSource` 在这里是 trait 对象，而 `Seek::stream_position` 要求 `Self: Sized`
    // （clippy 的建议在此不可用），因此只能用 `SeekFrom::Current(0)` 取当前位置。
    #[allow(clippy::seek_from_current)]
    let Ok(start) = source.seek(SeekFrom::Current(0)) else {
        return Ok(());
    };
    let outcome = scan_riff_for_fmt(source);
    // 无论扫描结果如何，都把位置还给探测器 —— 后面的 `probe` 必须从头读。
    source.seek(SeekFrom::Start(start))?;
    outcome
}

/// [`precheck_riff_wave_fmt`] 的扫描主体。
///
/// 走法与上游 `symphonia-format-riff-0.6.1` 的 `ChunksReader::next` +
/// `WavReader::try_new` **逐条对齐**。对齐不是洁癖：本闸门的判据是"只拒上游真的会
/// panic 的那一份输入"，走法一旦与上游不同，两侧都会出错 ——
/// 走得**少**是漏洞（放行 ⇒ panic），走得**多**是误拒（上游根本不解析的字节被本闸门判死）。
///
/// | 上游行为 | 本函数的镜像 |
/// | :--- | :--- |
/// | `riff_len < 4` ⇒ `wav: invalid riff length`（报错，不 panic） | 直接 `Ok(())`，把报错留给上游 |
/// | `riff_len == u32::MAX`（流式 WAV）⇒ 父块长度未知 | `parent_len = None` |
/// | 否则父块上界 = `riff_len - 4`（`ChunksReader::new(Some(riff_len - 4), ..)`，`wave/mod.rs`） | 同值；越界即 `Ok(())` |
/// | 每个块头之前按 2 字节对齐（`consumed & 1`） | 同 |
/// | 未知块的块体用 `ignore_bytes(chunk_len)` 跳过 | `seek(size + (size & 1))` |
///
/// # Errors
///
/// 只在"上游那次 `u16` 乘法确实会溢出"、"上游那次 `u32` 移位确实会溢出"
/// （见 [`refuse_extensible_fmt_shift_overflow`]），或扫描预算用尽时返回
/// [`DecodeError::Malformed`]。
fn scan_riff_for_fmt(source: &mut dyn MediaSource) -> DecodeResult<()> {
    let mut header = [0u8; 12];
    if source.read_exact(&mut header).is_err() {
        return Ok(());
    }
    if header[0..4] != b"RIFF"[..] || header[8..12] != b"WAVE"[..] {
        return Ok(());
    }
    // 上游只走"RIFF 声明的那段块区"，所以本扫描也必须停在那里。
    let riff_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if riff_len < 4 {
        return Ok(());
    }
    let parent_len = if riff_len == u32::MAX {
        None
    } else {
        Some(u64::from(riff_len) - 4)
    };

    // 父块内已消耗的字节数（含填充字节），口径与上游 `ChunksReader.consumed` 相同。
    let mut consumed: u64 = 0;
    for _ in 0..RIFF_PRECHECK_MAX_CHUNKS {
        // 上游的顺序：先判"到父块末尾了吗"，再对齐，再判"还够一个 8 字节块头吗"。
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
            // 上游不看 `fmt ` 的声明长度，一律先读 16 字节字段（`chunks.rs:415-424`），
            // 所以这里也读 16 字节，而不是相信 `size`。
            let mut body = [0u8; 16];
            if source.read_exact(&mut body).is_err() {
                return Ok(());
            }
            let format_tag = u16::from_le_bytes([body[0], body[1]]);
            let num_channels = u16::from_le_bytes([body[2], body[3]]);
            let bits_per_sample = u16::from_le_bytes([body[14], body[15]]);
            if format_tag == WAVE_FORMAT_PCM {
                // 只有 tag 1 + 上游接受的位深才会走到那次乘法；其余形状上游自己会报错。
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
                // 第二处上游未检查算术（`fix_wave_channel_mask` 的 `u32` 移位）。tag 1 的
                // 那次 `u16` 乘法挡不住它，所以这里必须单独判。
                refuse_extensible_fmt_shift_overflow(source, size, num_channels, bits_per_sample)?;
            }
            return Ok(());
        }
        // 未知块。上游用 `ignore_bytes(chunk_len)` 跳过块体，**不会**再多吃一个块头：
        // 块头那 8 字节已经在上面读掉了，所以这里只前进"块体 + 奇数长度的填充字节"。
        //
        // ⚠ 2026-10-09 实测更正：改建前这里写的是 `8 + size + (size & 1)`，即每跳一个块
        // 就多走 8 字节，扫描从此脱离块网格。后果是只要 `fmt ` 前面有任何**非零长度**
        // 的块（真实 WAV 里的 `JUNK` / `LIST` / `bext` 很常见），或者有**奇数个** 0 长度
        // 块，扫描就再也找不到 `fmt `，于是放行给上游，而上游那次 `u16` 乘法
        // （现位于 `wave/chunks.rs` 第 100 行）把进程 panic 掉 —— 这道闸门存在的
        // 唯一理由正好被它自己的前进量抵消了。
        let skip = u64::from(size).saturating_add(u64::from(size & 1));
        consumed = consumed.saturating_add(skip);
        let advance = i64::try_from(skip).unwrap_or(i64::MAX);
        if source.seek(SeekFrom::Current(advance)).is_err() {
            return Ok(());
        }
    }
    // 扫描预算用尽：**保守拒绝**。此时的块结构已经不可信，放行等于把没看过的字节
    // 交给上游那个会 panic 的乘法（[ARCH-SEC-003]、不可信输入零 panic）。
    Err(DecodeError::Malformed {
        detail: format!(
            "RIFF/WAVE has more than {RIFF_PRECHECK_MAX_CHUNKS} chunks before its fmt chunk; \
             refusing to hand the file to the parser"
        ),
    })
}

/// 上游 `read_ext_fmt` → `fix_wave_channel_mask` 的**未检查移位**：只拒这一份输入。
///
/// 上游事实（逐行读源码得到；本 crate **不能**修改上游）：
/// `fix_wave_channel_mask`（现位于 `wave/chunks.rs` 第 682 行）先算
/// `channel_diff = num_channels as i32 - channel_mask.count_ones() as i32`，在
/// `channel_diff > 0` 时执行 `1u32 << channel_diff`（第 690 行）。`channel_diff >= 32`
/// 就是一次移位溢出 —— debug 构建与 `overflow-checks = true` 的 release 构建都会
/// panic，而**134 字节**的畸形文件就足以触发（实测读数见判据
/// `a_wave_extensible_fmt_that_shift_overflows_is_refused_not_a_panic`）。
///
/// 本函数**只**在"上游真的会走到那次移位"时说拒绝：它在移位之前的分支逐条镜像上游
/// （声明长度 < 40、`cbSize != 22`、位深不是 8 的倍数、GUID 是 Ambisonic 或未知、
/// 各子格式自己的位深约束）。任何一条不满足时上游都会先报错、不会 panic，此时本函数
/// 返回 `Ok(())`，把判定留给上游 —— 这与"只拒"的取舍一致：宁可让上游去报自己的错，
/// 也不用一条**不成立**的理由拒绝一个文件。
///
/// # Errors
///
/// 上游那次移位确实会溢出时返回 [`DecodeError::Malformed`]。
fn refuse_extensible_fmt_shift_overflow(
    source: &mut dyn MediaSource,
    size: u32,
    num_channels: u16,
    bits_per_sample: u16,
) -> DecodeResult<()> {
    // 上游 `read_ext_fmt` 的第一条：声明长度 < 40 直接 `decode_error`，走不到移位。
    if size < 40 {
        return Ok(());
    }
    // 40 字节块体里剩下的 24 字节，顺序与上游读取顺序一致：
    // `cbSize(2)` → `valid_bits_per_sample(2)` → `channel_mask(4)` → `sub_format_guid(16)`。
    let mut ext = [0u8; 24];
    if source.read_exact(&mut ext).is_err() {
        return Ok(());
    }
    // `cbSize` 必须是 22（`WaveFormatEx` 的 22 字节扩展），否则上游报错。
    if u16::from_le_bytes([ext[0], ext[1]]) != 22 {
        return Ok(());
    }
    let valid_bits = u16::from_le_bytes([ext[2], ext[3]]);
    // 上游在读到 `cbSize`/`valid_bits` 之后、读声道掩码之前就拒绝非 8 倍数位深。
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
///
/// 只有**声道掩码定位**的四个子格式会走到那里（`sub_format_guid` 为 PCM / IEEE_FLOAT /
/// ALAW / MULAW）。上游另外还认两个 Ambisonic B-format GUID，它们走
/// `map_amb_channel_count`（没有移位），其余 GUID 直接 `unsupported_error` —— 这两类对
/// 本闸门是**同一个**结论（`false`），因此这里只认那四个，不给 Ambisonic 单开分支：
/// 开了也观察不到差别（判据 `the_extensible_gate_refuses_only_the_shape_that_really_
/// shifts_over` 的 Ambisonic 用例与"未知 GUID"用例走的就是同一条返回路径）。
///
/// 每个子格式在移位之前还有自己的位深约束（不满足时上游报错），这里一并镜像：位深不合法
/// 的输入由上游报它自己的错，不由本条闸门冒充"移位会溢出"。
fn reaches_the_wave_channel_mask_fix(
    sub_format: &[u8],
    bits_per_sample: u16,
    valid_bits: u16,
) -> bool {
    if sub_format == WAVE_SUBTYPE_PCM {
        // 上游：位深 ∈ {8,16,24,32}（0 与 > 32 先报错），且 `valid <= bits`。
        matches!(bits_per_sample, 8 | 16 | 24 | 32) && valid_bits <= bits_per_sample
    } else if sub_format == WAVE_SUBTYPE_IEEE_FLOAT {
        // 上游：`valid == bits`，且位深 ∈ {32,64}。
        matches!(bits_per_sample, 32 | 64) && valid_bits == bits_per_sample
    } else if sub_format == WAVE_SUBTYPE_ALAW || sub_format == WAVE_SUBTYPE_MULAW {
        // 上游：a-law / mu-law 只接受 8 位。
        bits_per_sample == 8
    } else {
        // Ambisonic 与未知 GUID：上游不调用那次移位。把这两类当成"会走到移位"的代价是
        // **误拒**（用一个不成立的理由拒绝文件），因此判据里各有一条对照。
        false
    }
}

/// 上游 `fix_wave_channel_mask` 里那次移位会不会 panic。
///
/// 上游（现位于 `wave/chunks.rs` 第 690 行）算的是：
/// `channel_diff = num_channels - channel_mask.count_ones()`，只在 `channel_diff > 0` 时执行
/// `channel_mask |= ((1 << channel_diff) - 1) << shift`，移位量
/// `shift = 32 - (!channel_mask).leading_ones()` 是 mask 的**最高零位**。
///
/// 这次构造有**两个**独立的 panic 来源，缺一不可：
///
/// 1. **内移** `(1 << channel_diff) - 1`：移位量 `channel_diff >= 32` 时这次左移即溢出
///    （实测的 panic 文本是 `attempt to shift left with overflow`）。这正是改建前唯一的
///    条件 `num_channels >= popcount + 32`；
/// 2. **外移** `… << shift`：移位量 `shift >= 32` 时同样溢出。`leading_ones()` 恒 ≤ 32，
///    因此 `shift >= 32` 等价于 `(!channel_mask).leading_ones() == 0`，也就是
///    **mask 的第 31 位是 1**。
///
/// 改建前只判第一条，于是漏掉第二条的**全部**形状 —— 例如 `33` 声道 +
/// `channel_mask = 0xAAAA_AAAA`（`channel_diff = 17`、`shift = 32`）会直接 panic 在
/// 上游第 690 行。这一族不是边角料：`channel_mask = 0x8000_0000` 只有一个掩码位，
/// 只要声道数 > 1 就落入其中。
///
/// 等价性有一条**穷举交叉验证**（`/tmp` 探针，逐字复制上游函数并用 `catch_unwind`
/// 当基准）：在 2 184 组固定 `(channels, mask)` 与 300 000 组伪随机对上，这条条件
/// **漏判 0 组、误拒 0 组**；改建前的条件在同一批上漏判 279 + 63 组。
/// 判据 `a_wave_extensible_fmt_whose_channel_mask_shift_overflows_is_refused_not_a_panic`
/// 给出其中的具体读数。
///
/// 另外记一笔给下一位：**建模这条闸门时不要假设那次构造按统一的 u32 宽度求值**。
/// 实测（同一支探针）上游在这一侧对参数比 u32 更宽容 —— 只有内移的移位量
/// `channel_diff >= 32`、以及外移的移位量 `shift >= 32` 这两种情形真的 panic。
/// 按"u32 位跨度 `shift + channel_diff > 32`"去推会算出一个**不存在的** panic 集合，
/// 让闸门白白多拒 203 组：这 203 组的上游结果与逐位正确的 u32 结果完全一致
/// （探针逐组比对过），因此它们既不是畸形文件，也不是上游会拒绝的文件。
/// 上面两条是唯一判据。
fn would_channel_mask_fix_overflow(num_channels: u16, channel_mask: u32) -> bool {
    // 内移：`channel_diff >= 32` ⇒ 移位量非法。
    if u32::from(num_channels) >= channel_mask.count_ones() + 32 {
        return true;
    }
    // `channel_diff == 0` 时上游不进移位分支（`else` 那条 `while` 的循环条件一开始就为假）。
    if channel_mask.count_ones() >= u32::from(num_channels) {
        return false;
    }
    // 外移：`shift >= 32` ⇔ `(!mask).leading_ones() == 0` ⇔ mask 的第 31 位是 1。
    (!channel_mask).leading_ones() == 0
}

/// 不可回退源允许的**连续无进展读取**次数（[`std::io::ErrorKind::Interrupted`] 重试的上界）。
///
/// 单位：次。这个上界**不是**一个新的魔数，而是从调用方的输入字节预算
/// （[`crate::limits::PcmBudget::max_input_bytes`]）推导出来的：预算每容纳一个
/// [`SLURP_CHUNK_BYTES`] 读取分块就多允许一次无进展重试，另加**一次保底** ——
/// 一次合法的 `EINTR` 必须能被容忍，即使预算是 0（否则零预算的源会在被判定"输入过大"
/// 之前先报一个不成理由的 I/O 错误）。
///
/// 为什么要上界：`Interrupted` 的语义是"这次读**没有**交出任何字节"，重试它不消耗任何
/// 资源。于是一个**永远**报 `Interrupted` 的源会让 [`slurp_unseekable`] 的循环永不返回
/// （挂死），而本 crate 的契约是不可信输入只返回 [`DecodeError`]（`MUST-GATE-011`）。
///
/// 上界取"预算能容纳的分块数 + 1"而不是写死的数字，是为了让它随预算伸缩：默认预算
/// （约 8.3 GiB）允许约 126 500 次，预算 0 只允许 1 次。判据
/// `consecutive_interrupts_are_bounded_by_the_input_byte_budget` 逐档复算这条公式，
/// 并钉住"上界加一即返回源自己的 I/O 错误"。
fn unseekable_retry_allowance(max_input_bytes: u64) -> u64 {
    (max_input_bytes / SLURP_CHUNK_BYTES as u64).saturating_add(1)
}

/// 把一份**不可回退**的输入整份读进内存，并在读取过程中施加输入字节闸门。
///
/// 为什么必须边读边查：不可回退的源无法先量长度（[`MediaSource::byte_len`] 对管道可能是
/// `None`），"读完再查"等于"先把内存吃光再报错"。这里的判定与 [`limits::check_input_len`]
/// 同口径：**闭区间**（恰好等于 `max_input_bytes` 通过），超过一个字节即
/// [`LimitViolation::InputTooLarge`]（错误里的 `bytes` 是**投影值**，即"再读这一块会到多少"，
/// 而不是"读到多少才发现"）。
///
/// 读缓冲固定 [`SLURP_CHUNK_BYTES`]：与 [`crate::asset`] 的摘要缓冲同一个量级，与输入长度
/// 无关；增长用 `try_reserve`，因此"分配器说不"是错误而不是 abort。
///
/// **连续无进展的读取有上界**（`2026-10-10` 由裁决 `R33` 加上，见
/// [`unseekable_retry_allowance`]）：`Interrupted` 重试不消耗资源，因此一个永远报
/// `Interrupted` 的源会让本循环永不返回。上界由 `max_input_bytes` 推导，超限时报源自己的
/// I/O 错误。判据 `consecutive_interrupts_are_bounded_by_the_input_byte_budget` 钉住它。
///
/// # Errors
///
/// - 输入超过 `max_input_bytes` ⇒ [`LimitViolation::InputTooLarge`]；
/// - 分配器拒绝 ⇒ [`LimitViolation::AllocationRefused`]（该变体的计数**在这里的单位是
///   容器字节**，因为被增长的缓冲装的是容器字节，不是音频样本）；
/// - 连续无进展的读取超过 [`unseekable_retry_allowance`] ⇒ 源自身的 `Interrupted` 错误；
/// - 源自身的其他 I/O 失败原样上报。
fn slurp_unseekable(source: &mut dyn MediaSource, max_input_bytes: u64) -> DecodeResult<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut chunk = [0u8; SLURP_CHUNK_BYTES];
    // 连续无进展读取的次数。有进展就归零，因此它数的是**连续**重试 —— 一份长素材中间
    // 偶发几次 `EINTR` 不受影响。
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
                // 这一次读没有交出任何字节。重试本身不消耗资源，因此必须有上界，否则
                // 一个永远报 `Interrupted` 的源会让本循环**永不返回**（挂死）。
                //
                // 超限报源自己的那个 I/O 错误，而不是 `InputTooLarge`：没有任何字节被
                // 真的消耗，报一个字节数会是假话（真实字节的那道闸门在 `Ok` 分支里，
                // 口径与 [`limits::check_input_len`] 逐字相同，本处不改动它）。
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
///
/// 单独抽出来是为了让**每一条**"没出样本"的路径都必须经过它 —— 新增一条 `continue`
/// 而忘了记账，在代码审查里会显眼得多。闸门本身的算术住在
/// [`limits::IdleGuard`]（零依赖，本机可单独跑）。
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
///
/// 存在的理由：symphonia 只为 `std::fs::File` 与 `std::io::Cursor<T: AsRef<[u8]>>`
/// 提供实现。构造时量一次流长度（`byte_len`），因为容器的"总帧数"推算依赖它。
pub struct MeasuredSource<R> {
    inner: R,
    len: u64,
}

impl<R> MeasuredSource<R>
where
    R: Read + Seek + Send + Sync,
{
    /// 包一层并量出长度；构造后 reader 的位置与调用前相同。
    ///
    /// # Errors
    ///
    /// 底层 `seek` 失败时原样上报。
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
