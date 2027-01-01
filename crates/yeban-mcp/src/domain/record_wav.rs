//! `yeban_record_wav` 的实现：把 `ARCH-REC-001` 的**三段**接成一条 MCP 工具。

use std::io::Write;
use std::path::{Path, PathBuf};

use yeban_model::AssetHash;

pub use yeban_model::SampleRate;
use yeban_record::{RecordDrain, record_channel, record_channel_preflight};

use super::error::Fault;
use super::render;
use super::render_math as math;
use super::store;

/// 默认录制秒数（与 app 侧 `RecordOptions::default().seconds` 同值）。
pub const RECORD_WAV_DEFAULT_SECONDS: f64 = 2.0;

/// 默认采样率（Hz）。
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// 默认声道数。
pub const DEFAULT_CHANNELS: u16 = 2;

/// 默认测试音频率（Hz）。
pub const DEFAULT_TONE_HZ: f64 = 440.0;

/// 测试音的默认幅度（留足余量，⛔ 不削波）——与 app 侧同值。
pub const TONE_AMPLITUDE: f32 = 0.5;

/// 默认环容量（毫秒）⇒ 实际帧数由采样率换算（默认 1 秒的环）。
pub const DEFAULT_CAPACITY_MS: u32 = 1_000;

/// 默认抽取批大小（帧/次 `pump`）——与 app 侧同值。
pub const DEFAULT_DRAIN_BATCH: u32 = 4_096;

/// 单次录制的秒数上限（防呆闸门：不设它，一个 `seconds: 1e9` 会申请无界缓冲）。
pub const MAX_SECONDS: f64 = yeban_model::MAX_MASTER_SECONDS;

/// 工程支持的最高采样率（Hz）。依据 `yeban_model::SampleRate::ALL` 的最大项
pub const MAX_SAMPLE_RATE_HZ: u32 = yeban_model::SampleRate::Hz192000.hz();

/// 无锁环容量上限（帧）：最高采样率下 10 秒。
pub const MAX_CAPACITY_FRAMES: usize = MAX_SAMPLE_RATE_HZ as usize * 10;

/// 单次请求派生的总帧数上限：最高采样率下 60 秒（11_520_000 帧）。
pub const MAX_TOTAL_FRAMES: u64 = MAX_SAMPLE_RATE_HZ as u64 * 60;

/// 抽取批上限（帧/次）。批再大也一次抽不干超过环的容量（`drain_frames` 用
pub const MAX_DRAIN_BATCH: usize = MAX_CAPACITY_FRAMES;

/// 样本来源的**如实**文案（⛔ 不是声卡）。
pub const SOURCE_LABEL: &str = yeban_sfz::IN_MEMORY_SINE_SOURCE;

/// 抖动种子：录音侧用固定 `1`（录音没有"工程种子"；与
pub const DITHER_SEED: u32 = 1;

/// 一次已校验的录制请求（**还没有录制**）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecordRequest {
    /// 录制秒数。
    pub seconds: f64,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 声道数（1 或 2）。
    pub channels: u16,
    /// 环容量（帧）。
    pub capacity_frames: usize,
    /// 抽取批大小（帧/次）。
    pub drain_batch: usize,
    /// 测试音频率（Hz，保留 f64 精度；不再被收窄成 f32）。
    pub tone_hz: f64,
}

/// 解析并**校验** `yeban_record_wav` 的实参（⛔ 不碰文件系统）。
pub fn validate(
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Result<(PathBuf, RecordRequest), Fault> {
    let path = arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Fault::invalid_param_msg("`path` 必须是字符串 (输出 WAV 路径)"))?;
    if path.is_empty() {
        return Err(Fault::invalid_param_msg("`path` 不得为空串"));
    }
    let seconds = match arguments.get("seconds") {
        None => RECORD_WAV_DEFAULT_SECONDS,
        Some(value) => value.as_f64().ok_or_else(|| {
            Fault::invalid_param_msg(format!("`seconds` 必须是数字, 实际收到 {value}"))
        })?,
    };
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(Fault::invalid_param_msg(format!(
            "`seconds` 必须是有限正数, 实际收到 {seconds}"
        )));
    }
    if seconds > MAX_SECONDS {
        return Err(
            fault_json!(invalid_param, format!("`seconds` 超出单次上限 ({MAX_SECONDS} 秒), 实际 {seconds}"), "reason": "secondsExceedCap",
                "seconds": seconds,
                "maxSeconds": MAX_SECONDS,),
        );
    }
    let sample_rate = match arguments.get("sampleRate") {
        None => DEFAULT_SAMPLE_RATE,
        Some(value) => value
            .as_u64()
            .and_then(|rate| u32::try_from(rate).ok())
            .filter(|rate| *rate > 0)
            .ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`sampleRate` 必须是 > 0 的整数 (Hz), 实际收到 {value}"
                ))
            })?,
    };
    if yeban_model::SampleRate::from_hz(sample_rate).is_err() {
        let allowed = yeban_model::SampleRate::ALL.map(yeban_model::SampleRate::hz);
        let min_rate = allowed[0];
        return Err(fault_json!(invalid_param, format!(
                "`sampleRate` 必须是工程支持的采样率之一 ({allowed:?} Hz), 实际收到 {sample_rate}"
            ), "reason": "sampleRateUnsupported",
                "argument": "sampleRate",
                "actual": sample_rate,
                "allowed": allowed,
                "min": min_rate,
                "max": MAX_SAMPLE_RATE_HZ,));
    }
    let requested_frames = (seconds * f64::from(sample_rate)) as u64;
    if requested_frames > MAX_TOTAL_FRAMES {
        return Err(fault_json!(invalid_param, format!(
                "`seconds × sampleRate` 派生总帧数超出单次上限 ({MAX_TOTAL_FRAMES} 帧), 实际 {requested_frames} 帧 ({seconds} 秒 @ {sample_rate} Hz)"
            ), "reason": "totalFramesExceedCap",
                "argument": "seconds×sampleRate",
                "seconds": seconds,
                "sampleRate": sample_rate,
                "requestedFrames": requested_frames,
                "minTotalFrames": 1u64,
                "maxTotalFrames": MAX_TOTAL_FRAMES,));
    }
    let channels = match arguments.get("channels") {
        None => DEFAULT_CHANNELS,
        Some(value) => value
            .as_u64()
            .and_then(|channels| u16::try_from(channels).ok())
            .filter(|channels| matches!(channels, 1 | 2))
            .ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`channels` 只接受 1 (单声道) 或 2 (立体声), 实际收到 {value}"
                ))
            })?,
    };
    let capacity_frames = match arguments.get("capacityFrames") {
        None => usize::try_from(u64::from(sample_rate) * u64::from(DEFAULT_CAPACITY_MS) / 1_000)
            .unwrap_or(48_000)
            .max(1),
        Some(value) => value
            .as_u64()
            .and_then(|frames| usize::try_from(frames).ok())
            .filter(|frames| *frames > 0)
            .ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`capacityFrames` 必须是 > 0 的整数 (帧), 实际收到 {value}"
                ))
            })?,
    };
    if capacity_frames > MAX_CAPACITY_FRAMES {
        return Err(
            fault_json!(invalid_param, format!("`capacityFrames` 超出上限 ({MAX_CAPACITY_FRAMES} 帧), 实际 {capacity_frames}"), "reason": "capacityFramesExceedCap",
                "argument": "capacityFrames",
                "actual": capacity_frames,
                "min": 1usize,
                "max": MAX_CAPACITY_FRAMES,),
        );
    }
    let drain_batch = match arguments.get("drainBatch") {
        None => DEFAULT_DRAIN_BATCH as usize,
        Some(value) => value
            .as_u64()
            .and_then(|frames| usize::try_from(frames).ok())
            .filter(|frames| *frames > 0)
            .ok_or_else(|| {
                Fault::invalid_param_msg(format!(
                    "`drainBatch` 必须是 > 0 的整数 (帧), 实际收到 {value}"
                ))
            })?,
    };
    if drain_batch > MAX_DRAIN_BATCH {
        return Err(
            fault_json!(invalid_param, format!("`drainBatch` 超出上限 ({MAX_DRAIN_BATCH} 帧), 实际 {drain_batch}"), "reason": "drainBatchExceedCap",
                "argument": "drainBatch",
                "actual": drain_batch,
                "min": 1usize,
                "max": MAX_DRAIN_BATCH,),
        );
    }
    let tone_hz = match arguments.get("toneHz") {
        None => DEFAULT_TONE_HZ,
        Some(value) => {
            let raw_hz = value.as_f64().ok_or_else(|| {
                Fault::invalid_param_msg(format!("`toneHz` 必须是数字, 实际收到 {value}"))
            })?;
            let nyquist = f64::from(sample_rate) / 2.0;
            if !raw_hz.is_finite() || raw_hz <= 0.0 || raw_hz > nyquist {
                return Err(fault_json!(
                    invalid_param,
                    format!(
                        "`toneHz` 必须是 (0, {nyquist}] 内的有限正数 (Hz，不超过奈奎斯特频率), 实际收到 {raw_hz}"
                    ),
                    "reason": "parameterOutOfRange",
                    "field": "toneHz",
                    "received": value,
                    "min": 0.0,
                    "max": nyquist,
                ));
            }
            raw_hz
        }
    };
    Ok((
        store::expand_tilde_path(Path::new(path))?,
        RecordRequest {
            seconds,
            sample_rate,
            channels,
            capacity_frames,
            drain_batch,
            tone_hz,
        },
    ))
}

impl RecordRequest {
    /// 诚实描述这次请求（响应里原样回显）。
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "seconds": self.seconds,
            "sampleRate": self.sample_rate,
            "channels": self.channels,
            "capacityFrames": self.capacity_frames,
            "drainBatch": self.drain_batch,
            "toneHz": self.tone_hz,
            "bitDepth": render::OUTPUT_BIT_DEPTH,
        })
    }

    /// 请求的帧数（`seconds × sampleRate`，向下取整）。
    #[must_use]
    pub fn requested_frames(&self) -> u64 {
        (self.seconds * f64::from(self.sample_rate)) as u64
    }
}

/// **解码型 sink**：接住 `RecordDrain::pump` 写出的**小端 f32**（引擎文档的口径），
#[derive(Debug, Default)]
struct SampleSink {
    pending: Vec<u8>,
    samples: Vec<f32>,
}

impl SampleSink {
    /// 把完整的 4 字节组解成样本；不足 4 字节的尾巴留到下一次（`Write` 可能分批到达）。
    fn decode(&mut self) {
        let whole = self.pending.len() - self.pending.len() % 4;
        let (chunks, _rest) = self.pending[..whole].as_chunks::<4>();
        for chunk in chunks {
            self.samples.push(f32::from_le_bytes(*chunk));
        }
        self.pending.drain(..whole);
    }
}

impl Write for SampleSink {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.pending.extend_from_slice(buffer);
        self.decode();
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 一次录制的产物（`plan` 里录完 + 编码完；`apply` 只落盘）。
#[derive(Clone, Debug)]
pub struct RecordArtifact {
    /// 请求（响应里原样回显）。
    pub request: RecordRequest,
    /// 输出路径。
    pub path: PathBuf,
    /// 24-bit WAV 字节。
    pub bytes: Vec<u8>,
    /// 容器头字节数。
    pub header_bytes: usize,
    /// 载荷字节数。
    pub payload_bytes: usize,
    /// 成功写出的帧数（`RecordDrain::frames_written`）。
    pub frames_written: u64,
    /// **整帧**成功推入的帧数（`RecordSender::pushed_frames`）。
    pub pushed: u64,
    /// 因环满被丢弃的帧数（**帧**级；本模块自己数，见模块文档 ②）。
    pub dropped: u64,
    /// 浮点峰值（量化之前）。
    pub peak: f32,
    /// 样本来源文案（⛔ 不是声卡；含本请求实际 toneHz，ISS-MXXD8HS3）。
    pub source: String,
}

impl RecordArtifact {
    /// 容器字节的 SHA-256。
    #[must_use]
    pub fn sha256(&self) -> String {
        AssetHash::of_bytes(&self.bytes).as_str().to_owned()
    }

    /// [G12] "样本不是工程音频"的**显式**读数（预览与响应共用一处定义 ⇒ 不会漂移）。
    const NOT_PROJECT_BOUNCE: bool = true;

    /// [G12] 指路：录工程声音的替代工具（接工程源本身是待裁项 HD-69，不在此擅自接线）。
    #[must_use]
    fn project_bounce_alternative() -> serde_json::Value {
        serde_json::json!({
            "projectBounce": {
                "tool": "yeban_render_master",
                "why": "`yeban_record_wav` 只录内存测试音 (ARCH-REC-001)；要录工程的声音请改用 `yeban_render_master`"
            }
        })
    }

    /// `dryRun` 预览（同一批实测数字 + `wouldWrite`；**不落盘**）。
    #[must_use]
    pub fn preview(&self) -> serde_json::Value {
        serde_json::json!({
            "source": self.source,
            "notProjectBounce": Self::NOT_PROJECT_BOUNCE,
            "alternatives": Self::project_bounce_alternative(),
            "archRec": {
                "specId": "ARCH-REC-001",
                "phases": ["record_channel (构造期唯一分配)", "push_frame (整帧原子 + 帧级丢弃计数)", "RecordDrain::pump (后台抽干)"],
                "deviceStream": false,
            },
            "request": self.request.to_value(),
            "requestedFrames": self.request.requested_frames(),
            "framesWritten": self.frames_written,
            "pushed": self.pushed,
            "dropped": self.dropped,
            "peak": self.peak,
            "wouldWrite": {
                "path": self.path.display().to_string(),
                "format": "wav",
                "frames": self.frames_written,
                "bytes": self.bytes.len(),
                "headerBytes": self.header_bytes,
                "payloadBytes": self.payload_bytes,
                "sha256": self.sha256(),
                "bitDepth": render::OUTPUT_BIT_DEPTH,
                "channels": self.request.channels,
                "sampleRate": self.request.sample_rate,
            },
        })
    }

    /// 真调用响应的 `data`。
    #[must_use]
    pub fn response_data(&self) -> serde_json::Value {
        serde_json::json!({
            "recorded": true,
            "path": self.path.display().to_string(),
            "format": "wav",
            "bitDepth": render::OUTPUT_BIT_DEPTH,
            "channels": self.request.channels,
            "sampleRate": self.request.sample_rate,
            "framesWritten": self.frames_written,
            "requestedFrames": self.request.requested_frames(),
            "pushed": self.pushed,
            "dropped": self.dropped,
            "bytes": self.bytes.len(),
            "headerBytes": self.header_bytes,
            "payloadBytes": self.payload_bytes,
            "sha256": self.sha256(),
            "peak": self.peak,
            "source": self.source,
            "notProjectBounce": Self::NOT_PROJECT_BOUNCE,
            "alternatives": Self::project_bounce_alternative(),
            "deviceStream": false,
            "request": self.request.to_value(),
            "dither": "TPDF, seed 1 (ARCH-FMT-001; 与 app 侧 record_wav 同一条口径)",
            "bwf": false,
            "bext": "none (本工具不写 bext/时间戳 ⇒ 同一请求逐字节可复现)",
            "atomic": true,
            "strategy": "同目录 .tmp-{ulid} + File::sync_all + rename (ARCH-SEC-004)",
            "unsupported": ["deviceInputStream", "inputLatencyCompensation"],
        })
    }
}

/// 录一段**测试音**并编码成 24-bit WAV（三段式 + 一次编码；⛔ 不落盘）。
pub fn record(request: &RecordRequest) -> Result<RecordArtifact, Fault> {
    let total_frames = request.requested_frames();
    let channels = usize::from(request.channels);
    record_channel_preflight(request.capacity_frames, request.channels).map_err(|error| {
        fault_json!(render_failed, format!("录音环容量预留失败: {error}"), "reason": "recordRingCapacityReserveFailed",
                "capacityFrames": request.capacity_frames,
                "channels": request.channels,)
    })?;
    let (mut sender, receiver) = record_channel(request.capacity_frames, request.channels);
    let mut drain = RecordDrain::new(receiver, SampleSink::default());
    let mut frame = vec![0.0_f32; channels];
    let mut phase = 0.0_f32;
    #[allow(clippy::cast_possible_truncation)]
    let step = core::f32::consts::TAU * request.tone_hz as f32 / request.sample_rate as f32;
    let mut dropped_frames = 0u64;
    for index in 0..total_frames {
        let value = libm::sinf(phase) * TONE_AMPLITUDE;
        frame.fill(value);
        if sender.spare_frames() >= 1 {
            let _ = sender.push_frame(&frame);
        } else {
            dropped_frames += 1;
        }
        phase = (phase + step) % core::f32::consts::TAU;
        if (index + 1) % u64::try_from(request.drain_batch).unwrap_or(1) == 0 {
            while drain
                .pump(request.drain_batch)
                .map_err(|error| io_fault(&error))?
                > 0
            {}
        }
    }
    let pushed = sender.pushed_frames();
    loop {
        let written = drain
            .pump(request.drain_batch)
            .map_err(|error| io_fault(&error))?;
        if written == 0 {
            break;
        }
    }
    let frames_written = drain.frames_written();
    let sink = drain.into_inner();
    let peak = math::peak_of(&sink.samples);
    let (bytes, header_bytes, payload_bytes) = render::encode_container_without_bext(
        &sink.samples,
        request.sample_rate,
        request.channels,
        DITHER_SEED,
    )?;
    Ok(RecordArtifact {
        request: *request,
        path: PathBuf::new(),
        bytes,
        header_bytes,
        payload_bytes,
        frames_written,
        pushed,
        dropped: dropped_frames,
        peak,
        source: format!("in-memory-sine({}Hz)", request.tone_hz),
    })
}

/// 抽干失败 ⇒ `IO_ERROR`（联集里的既有码）。
fn io_fault(error: &std::io::Error) -> Fault {
    fault_json!(io_error, format!("录音抽干失败: {error}"), "reason": "recordDrainFailed", "ioError": error.kind().to_string())
}

/// 旧入口：录音产物固定 WAV，直接转给 T-FIX-1023 的统一门。
pub fn guard_output_path(output: &Path, project_path: &Path) -> Result<(), Fault> {
    store::guard_file_output(output, Some(project_path), "wav")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_and_stereo_wav_headers_match_requested_channels() {
        for (channels, expected_block_align) in [(1u16, 3u16), (2u16, 6u16)] {
            let req = RecordRequest {
                sample_rate: 48_000,
                seconds: 0.25,
                tone_hz: 440.0,
                channels,
                capacity_frames: 4096,
                drain_batch: 256,
            };
            let artifact = record(&req).expect("record should succeed");
            assert_eq!(artifact.bytes.get(0..4), Some(b"RIFF".as_slice()));
            let fmt_channels = u16::from_le_bytes([artifact.bytes[22], artifact.bytes[23]]);
            let byte_rate = u32::from_le_bytes([
                artifact.bytes[28],
                artifact.bytes[29],
                artifact.bytes[30],
                artifact.bytes[31],
            ]);
            let block_align = u16::from_le_bytes([artifact.bytes[32], artifact.bytes[33]]);
            assert_eq!(fmt_channels, channels, "channels header mismatch");
            assert_eq!(block_align, expected_block_align, "blockAlign mismatch");
            assert_eq!(
                byte_rate,
                48_000 * u32::from(expected_block_align),
                "byteRate mismatch"
            );
            assert_eq!(artifact.frames_written, 12_000);
            assert_eq!(
                artifact.payload_bytes,
                12_000 * usize::from(expected_block_align)
            );
        }
    }
}
