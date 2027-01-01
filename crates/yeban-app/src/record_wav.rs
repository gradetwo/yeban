//! 录音的**用户入口**：把一段 PCM 录成可回放的 WAV（`[ARCH-REC-001]` 的三段：建环 ⇒ 推帧 ⇒ 抽干落盘）。

use std::io::Write;
use std::path::{Path, PathBuf};

use yeban_engine::record::{RecordDrain, record_channel};
use yeban_render::dither::{PcmBuffer, quantize_i24};
use yeban_render::rf64::PcmFormat;
use yeban_render::rng::DeterministicDitherRng;
use yeban_render::wav::write_plain_wav;

/// 测试音的默认频率（A4）。
pub const TEST_TONE_HZ: f32 = 440.0;

/// 测试音的默认幅度（留足余量，⛔ 不削波）。
pub const TEST_TONE_AMPLITUDE: f32 = 0.5;

/// 样本来源的**如实**文案（⛔ 不是声卡）。
pub const SOURCE_LABEL: &str = yeban_sfz::IN_MEMORY_SINE_SOURCE;

/// ⭐ **零帧告警阈值**（毫秒；T-FIX-538）。
pub const CAPTURE_STALL_WARN_MS: u64 = 1_500;

/// 持续停帧时告警行的最小间隔（毫秒）：⛔ 不每个 tick 刷屏。
const CAPTURE_STALL_WARN_REPEAT_MS: u64 = 5_000;

/// 两个时刻之间的毫秒数（饱和到 `u64::MAX`；T-FIX-538 的读数换算唯一处）。
fn elapsed_ms(now: std::time::Instant, since: std::time::Instant) -> u64 {
    u64::try_from(now.duration_since(since).as_millis()).unwrap_or(u64::MAX)
}

/// ⭐ **T-FIX-508**：输入源连续这么久只返回 0 帧，就判定设备已停止送帧。
#[cfg(not(test))]
const INPUT_STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);
#[cfg(test)]
const INPUT_STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// 录制参数。
#[derive(Clone, Debug, PartialEq)]
pub struct RecordOptions {
    /// 录制秒数。
    pub seconds: f32,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 声道数。
    pub channels: u16,
    /// 环容量（帧）。**故意可小**：小环更容易观察到"环满 ⇒ 丢弃计数"。
    pub capacity_frames: usize,
    /// 抽取批大小（帧/次 `pump`）。
    pub drain_batch: usize,
    /// 测试音频率（Hz）。
    pub tone_hz: f32,
    /// 可选的单轨硬件输入通道路由（`None` = 保留源设备全通道交错）。
    pub input_route: Option<ChannelRoute>,
    /// Multi-track per-track hardware channel routes. When `len() > 1`, capture
    /// records the raw interleaved device stream and `land_sink` splits each
    /// take into distinct per-track WAV files (one per armed track).
    pub track_routes: Vec<ChannelRoute>,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            seconds: 2.0,
            sample_rate: 48_000,
            channels: 2,
            capacity_frames: 48_000,
            drain_batch: 4096,
            tone_hz: TEST_TONE_HZ,
            input_route: None,
            track_routes: Vec::new(),
        }
    }
}

/// 录制报告（形态照 `MidiImportReport`／`WavExportReport`：路径／帧数／丢弃／字节／来源）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordReport {
    /// 落盘路径。
    pub path: PathBuf,
    /// 成功写出的帧数（`RecordDrain::frames_written`）。
    pub frames: u64,
    /// **整帧**成功推入的帧数（`RecordSender::pushed_frames`）。
    pub pushed: u64,
    /// 因环满被丢弃的帧数（**帧**级；本模块自己数，见模块文档）。
    pub dropped: u64,
    /// 文件字节数。
    pub bytes: u64,
    /// 位深。
    pub bits: u16,
    /// 样本来源的**如实**文案（工程渲染／内存正弦；⛔ 不是声卡）。
    pub source: String,
    /// ⭐ T-FIX-1883：工程渲染录音里被**如实跳过**的音频片段原因（空 = 零跳过）。
    pub audio_clips_skipped: Vec<String>,
    /// ⭐ 捕获开始的走带 tick（T-FIX-239）：调用方在起录时给的
    pub start_tick: Option<u64>,
    /// ⭐ **T-FIX-758**：按墙钟与采样率对照 `pulled` 得到的输入时长缺口。
    pub gaps: RecordGaps,
    /// ⭐ **T-FIX-759**：录音期间输入流后端错误读数（运行期累计，停录时带入报告）。
    pub backend: InputBackendHealth,

    /// ⭐ **捕获健康读数**（T-FIX-538）：墙钟、零帧累计、输入流重建次数与失败。
    pub capture: CaptureHealth,

    /// ⭐ **T-FIX-2005294：循环录制的多遍 take**（第 2 遍起，按时间顺序）。
    pub additional_takes: Vec<RecordReport>,
    /// Per-track split WAV paths when recording multiple armed tracks with
    /// distinct channel routes (`track_id -> [main_take, take_2, ...]`).
    pub per_track_paths: std::collections::BTreeMap<yeban_model::EntityId, Vec<PathBuf>>,
}

/// ⭐ **T-FIX-759：输入源的后端健康读数**。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputBackendHealth {
    /// 后端错误回调总次数（含端点失效类）。
    pub errors: u64,
    /// 其中会让流失去意义的端点失效次数。
    pub endpoint_losses: u64,
    /// 首条错误的稳定种类编号（一次都没来 ⇒ `None`）。
    pub first_kind: Option<u8>,
}

impl InputBackendHealth {
    /// 合并一次控制面快照：计数只取较大值，首条种类只在还没有时落定。
    fn merge(&mut self, snapshot: Self) {
        self.errors = self.errors.max(snapshot.errors);
        self.endpoint_losses = self.endpoint_losses.max(snapshot.endpoint_losses);
        if self.first_kind.is_none() {
            self.first_kind = snapshot.first_kind;
        }
    }

    /// 一行可读读数（摘要 / UI 共用）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "input-backend-errors={} input-backend-endpoint-losses={} input-backend-first-kind={}",
            self.errors,
            self.endpoint_losses,
            self.first_kind
                .map_or_else(|| "<none>".to_owned(), |kind| kind.to_string())
        )
    }

    /// ⭐ **UI 警告文案**：后端报过错 ⇒ 本 take 可以保留，但**绝不能**按无错成功静默。
    #[must_use]
    pub fn ui_warning(&self, path: &Path) -> Option<String> {
        (self.errors > 0).then(|| {
            format!(
                "录音完成但输入后端报告了 {} 次错误（端点失效 {} 次，首类 kind={}）。\
                 WAV 已保留：{}；本条 take 需检查输入设备。",
                self.errors,
                self.endpoint_losses,
                self.first_kind
                    .map_or_else(|| "<none>".to_owned(), |kind| kind.to_string()),
                path.display()
            )
        })
    }
}

/// ⭐ **T-FIX-758：一次录音的输入时长缺口读数**。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordGaps {
    /// 有缺口的块间区间数（微小时钟抖动也会计入；是否响亮看 [`Self::is_loud`]）。
    pub count: u32,
    /// 全部缺口累计时长（毫秒，按采样率折算）。
    pub total_ms: u64,
    /// 单次最大缺口（毫秒）。
    pub max_ms: u64,
    /// 全部缺口累计缺失帧数。
    pub missing_frames: u64,
    /// 参与对照的应得帧数总和（累计占比的分母）。
    pub expected_frames: u64,
}

/// ⭐ **T-FIX-1909：录音中的实时状态快照**。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordLiveStatus {
    /// 本次会话的预备拍总帧数（0 = 没有预备拍）。
    pub count_in_total_frames: u64,
    /// 预备拍还剩多少帧（正式录音开始后恒为 0）。
    pub count_in_remaining_frames: u64,
    /// 是否已经越过预备拍、进入正式录音。
    pub recording_started: bool,
    /// ⭐ **T-FIX-2005294：捕获是否已打开**（punch-in 之后才推帧）。
    pub capture_open: bool,
    /// 与停录报告同口径的实时缺口读数（预备拍期间为空）。
    pub gaps: RecordGaps,
}

impl RecordLiveStatus {
    /// 预备拍剩余是否应当显示：正式录音开始后立即清除。
    #[must_use]
    pub fn count_in_visible(&self) -> bool {
        !self.recording_started && self.count_in_remaining_frames > 0
    }

    /// 录音中达到既有 [`RecordGaps::is_loud`] 阈值时的预警读数。
    #[must_use]
    pub fn gap_warning(&self) -> Option<RecordGaps> {
        (self.recording_started && self.gaps.is_loud()).then_some(self.gaps)
    }

    /// 预备拍剩余秒数（按会话采样率折算）。
    #[must_use]
    pub fn count_in_remaining_seconds(&self, sample_rate: u32) -> f64 {
        if sample_rate == 0 {
            return 0.0;
        }
        self.count_in_remaining_frames as f64 / f64::from(sample_rate)
    }
}

impl RecordGaps {
    /// 缺口帧占应得帧的百分比（`0.0` = 没有可对照区间）。
    #[must_use]
    pub fn ratio_percent(&self) -> f64 {
        if self.expected_frames == 0 {
            return 0.0;
        }
        (self.missing_frames as f64) * 100.0 / (self.expected_frames as f64)
    }

    /// 验收阈值：单次缺口 **>100 ms**，或累计缺口 **>1%**。
    #[must_use]
    pub fn is_loud(&self) -> bool {
        self.max_ms > 100
            || (self.expected_frames > 0
                && self.missing_frames.saturating_mul(100) > self.expected_frames)
    }

    /// 一行可读读数（摘要 / UI 提示共用，⛔ 不隐藏缺口）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "gaps={} gap-total-ms={} gap-max-ms={} gap-ratio={:.2}%",
            self.count,
            self.total_ms,
            self.max_ms,
            self.ratio_percent()
        )
    }
}

/// 内部累计器：只在**正块**上取对照点，避免每 1 ms 轮询把正常块内时间算成缺口。
#[derive(Debug)]
struct InputGapMeter {
    sample_rate: u32,
    last: Option<(std::time::Instant, u64)>,
    gaps: RecordGaps,
}

impl InputGapMeter {
    fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            last: None,
            gaps: RecordGaps::default(),
        }
    }

    /// `pulled` = 本次会话**累计**从源拉到的帧数（含预备拍；相邻差即区间实际帧）。
    fn observe(&mut self, at: std::time::Instant, pulled: u64) {
        if let Some((last_at, last_pulled)) = self.last {
            let elapsed = at.saturating_duration_since(last_at);
            let expected = (elapsed.as_secs_f64() * f64::from(self.sample_rate)) as u64;
            let actual = pulled.saturating_sub(last_pulled);
            self.gaps.expected_frames = self.gaps.expected_frames.saturating_add(expected);
            if expected > actual {
                let missing = expected - actual;
                let ms = missing
                    .saturating_mul(1000)
                    .checked_div(u64::from(self.sample_rate))
                    .unwrap_or(u64::MAX);
                self.gaps.count = self.gaps.count.saturating_add(1);
                self.gaps.missing_frames = self.gaps.missing_frames.saturating_add(missing);
                self.gaps.total_ms = self.gaps.total_ms.saturating_add(ms);
                self.gaps.max_ms = self.gaps.max_ms.max(ms);
            }
        }
        self.last = Some((at, pulled));
    }

    /// 当前累计缺口的只读快照（live 发布用；`finish` 才按缺失帧重算总毫秒）。
    fn snapshot(&self) -> RecordGaps {
        self.gaps
    }

    fn finish(mut self) -> RecordGaps {
        self.gaps.total_ms = self
            .gaps
            .missing_frames
            .saturating_mul(1000)
            .checked_div(u64::from(self.sample_rate))
            .unwrap_or(u64::MAX);
        self.gaps
    }
}

impl RecordReport {
    /// ⭐ T-FIX-1883：跳过音频片段的单行汇总（条数＋原因）；零跳过 ⇒ `None`。
    #[must_use]
    pub fn audio_clip_skip_summary(&self) -> Option<String> {
        if self.audio_clips_skipped.is_empty() {
            return None;
        }
        Some(format!(
            "跳过 {} 条音频片段；原因: {}",
            self.audio_clips_skipped.len(),
            self.audio_clips_skipped.join("；")
        ))
    }

    /// 一行可读摘要（CLI 打印它）。
    #[must_use]
    pub fn summary(&self) -> String {
        let base = format!(
            "recorded-wav: path={} frames={} dropped={} bytes={} source={} start-tick={} {} {} \
wall-ms={} stalled-ms={} rebuilds={} rebuild-failures={}",
            self.path.display(),
            self.frames,
            self.dropped,
            self.bytes,
            self.source,
            self.start_tick
                .map_or_else(|| "<none>".to_owned(), |tick| tick.to_string()),
            self.gaps.summary(),
            self.backend.summary(),
            self.capture.wall_ms,
            self.capture.stalled_ms,
            self.capture.rebuilds,
            self.capture.rebuild_failures,
        );
        if self.additional_takes.is_empty() {
            base
        } else {
            format!("{base} takes={}", self.additional_takes.len() + 1)
        }
    }
}

/// ⭐ **捕获健康读数**（T-FIX-538）：墙钟与帧数的一致性、零帧累计、重建记账。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureHealth {
    /// 采集窗口的墙钟毫秒（工作线程起跑 → 停录）。
    pub wall_ms: u64,
    /// 窗口内**连续零帧**时段的累计毫秒。
    pub stalled_ms: u64,
    /// 输入流重建**尝试**次数（含失败）。
    pub rebuilds: u64,
    /// 重建失败次数。
    pub rebuild_failures: u64,
    /// 最后一次重建失败的原因（成功重建不清它 —— "这条 take 里失败过"是事实）。
    pub last_rebuild_error: Option<String>,
}

impl CaptureHealth {
    /// 按墙钟与采样率换算的**应有**帧数（与 `frames` 比 ⇒ 一致性读数）。
    #[must_use]
    pub fn expected_frames(&self, sample_rate: u32) -> u64 {
        self.wall_ms
            .saturating_mul(u64::from(sample_rate))
            .saturating_div(1_000)
    }

    /// 零帧累计是否超过给定阈值（毫秒）。
    #[must_use]
    pub const fn is_stalled(&self, threshold_ms: u64) -> bool {
        self.stalled_ms >= threshold_ms
    }

    /// 一行机器可读读数（`RECORD-CAPTURE wall-ms=... stalled-ms=...`）。
    #[must_use]
    pub fn machine_line(&self) -> String {
        format!(
            "RECORD-CAPTURE wall-ms={} stalled-ms={} rebuilds={} rebuild-failures={} last-error={}",
            self.wall_ms,
            self.stalled_ms,
            self.rebuilds,
            self.rebuild_failures,
            self.last_rebuild_error.as_deref().map_or_else(
                || "none".to_owned(),
                |text| {
                    let mut token = String::with_capacity(text.len());
                    for ch in text.chars() {
                        token.push(if ch.is_whitespace() { '_' } else { ch });
                    }
                    token
                }
            ),
        )
    }
}

/// 录制失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordError {
    /// 抽干/写盘时的 I/O 失败（含目标不可写）。
    Io(String),
    /// WAV 写出被拒（`write_plain_wav` 的裁决）。
    Write(String),
    /// 参数非法（0 秒 / 0 声道 / 0 容量）。
    Invalid(String),
    /// 工程渲染失败（空工程 / 计划编译 / 引擎装载）。
    Render(String),
    /// ⭐ **输入源打不开**（`[ARCH-REC-001]` 任务单 `#88`）：设备缺失 / 协商不匹配 /
    Source(String),
    /// ⭐ **T-FIX-508**：已经开始的录音，输入源连续 [`INPUT_STALL_TIMEOUT`] 返回 0 帧
    InputLost(String),
}

impl core::fmt::Display for RecordError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Io(reason) => write!(formatter, "录音抽干失败: {reason}"),
            Self::Write(reason) => write!(formatter, "写出 WAV 失败: {reason}"),
            Self::Invalid(reason) => write!(formatter, "录音参数非法: {reason}"),
            Self::Render(reason) => write!(formatter, "工程渲染失败: {reason}"),
            Self::Source(reason) => write!(formatter, "打开录音输入源失败: {reason}"),
            Self::InputLost(reason) => write!(formatter, "录音输入中断: {reason}"),
        }
    }
}

impl core::error::Error for RecordError {}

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

/// ⭐ **T-FIX-2005294：按帧跨度轮换 take 的写入器**（循环录制用）。
struct TakeRotatingSink {
    /// 未满 4 字节的尾巴（与 `SampleSink::pending` 同一语义）。
    pending: Vec<u8>,
    /// 已封存的遍（每遍一个**匿名临时文件**，只存原始小端 f32 字节）。
    takes: Vec<TakeSpool>,
    /// 正在填的这一遍。
    current: TakeSpool,
    /// 当前遍已有的帧数。
    current_frames: u64,
    /// 首遍的帧长。
    first_span_frames: u64,
    /// 其余遍的帧长。
    span_frames: u64,
    /// 声道数（帧 = 样本数 / 声道数）。
    channels: u16,
}

/// 一遍 take 的**磁盘 spool**：匿名的临时文件（64 KiB 缓冲写入，直接写 LE 字节），写满就轮换。
struct TakeSpool {
    file: std::io::BufWriter<std::fs::File>,
    frames: u64,
}

impl TakeSpool {
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            file: std::io::BufWriter::with_capacity(64 * 1024, tempfile::tempfile()?),
            frames: 0,
        })
    }

    fn write_le_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.file.write_all(bytes)
    }

    #[cfg(test)]
    fn write_samples(&mut self, samples: &[f32]) -> std::io::Result<()> {
        let mut bytes = Vec::with_capacity(samples.len().min(1024) * 4);
        for chunk in samples.chunks(1024) {
            bytes.clear();
            for sample in chunk {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            self.write_le_bytes(&bytes)?;
        }
        Ok(())
    }

    fn rewind(&mut self) -> std::io::Result<()> {
        use std::io::Seek as _;
        self.file.flush()?;
        self.file.get_mut().seek(std::io::SeekFrom::Start(0))?;
        Ok(())
    }
}

impl TakeRotatingSink {
    fn new(first_span_frames: u64, span_frames: u64, channels: u16) -> std::io::Result<Self> {
        Ok(Self {
            pending: Vec::new(),
            takes: Vec::new(),
            current: TakeSpool::new()?,
            current_frames: 0,
            first_span_frames,
            span_frames,
            channels,
        })
    }

    fn current_span_frames(&self) -> u64 {
        if self.takes.is_empty() {
            self.first_span_frames
        } else {
            self.span_frames
        }
    }

    fn seal_current(&mut self) -> std::io::Result<()> {
        let next = TakeSpool::new()?;
        let sealed = std::mem::replace(&mut self.current, next);
        self.takes.push(sealed);
        self.current_frames = 0;
        Ok(())
    }

    /// 收尾：已封存的遍 ＋ 正在填的这一遍（即使 0 帧也保留一位，调用方按帧数
    fn finish(mut self) -> std::io::Result<Vec<TakeSpool>> {
        let mut takes = std::mem::take(&mut self.takes);
        takes.push(self.current);
        for take in &mut takes {
            take.rewind()?;
        }
        Ok(takes)
    }
}

impl std::io::Write for TakeRotatingSink {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.pending.extend_from_slice(buffer);
        let width = usize::from(self.channels.max(1));
        let frame_bytes = width * 4;
        let whole_frames = self.pending.len() / frame_bytes;
        let whole_bytes = whole_frames * frame_bytes;
        let mut byte_offset = 0usize;
        while byte_offset < whole_bytes {
            let span = self.current_span_frames();
            let remaining_frames = span.saturating_sub(self.current_frames);
            if remaining_frames == 0 {
                self.seal_current()?;
                continue;
            }
            let avail_frames = (whole_bytes - byte_offset) / frame_bytes;
            let frames_here = avail_frames.min(remaining_frames as usize);
            if frames_here == 0 {
                break;
            }
            let take_bytes = frames_here * frame_bytes;
            self.current
                .write_le_bytes(&self.pending[byte_offset..byte_offset + take_bytes])?;
            self.current.frames += frames_here as u64;
            self.current_frames += frames_here as u64;
            byte_offset += take_bytes;
            if self.current_frames >= span {
                self.seal_current()?;
            }
        }
        self.pending.drain(..byte_offset);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.current.file.flush()
    }
}

/// 录制时长 → 总帧数，并复用导出同一条帧数上限闸门；超限在分配/循环前响亮拒绝。
fn record_total_frames(options: &RecordOptions) -> Result<u64, RecordError> {
    if !options.seconds.is_finite() || options.seconds <= 0.0 {
        return Err(RecordError::Invalid("录制秒数必须大于 0".to_owned()));
    }
    let total_frames = (options.seconds * options.sample_rate as f32) as u64;
    if let Err(reason) = crate::export_wav::validate_export_frames(total_frames) {
        return Err(RecordError::Invalid(reason));
    }
    Ok(total_frames)
}

/// 录一段**测试音**并落成 WAV：建环 ⇒ 推帧 ⇒ 抽干 ⇒ 量化 ⇒ 一次落盘。
pub fn record_test_tone(path: &Path, options: &RecordOptions) -> Result<RecordReport, RecordError> {
    let total_frames = record_total_frames(options)?;
    if options.channels == 0 || options.capacity_frames == 0 || options.drain_batch == 0 {
        return Err(RecordError::Invalid(
            "声道数 / 环容量 / 抽取批大小都必须大于 0".to_owned(),
        ));
    }

    let (mut sender, receiver) = record_channel(options.capacity_frames, options.channels);

    let mut drain = RecordDrain::new(receiver, SampleSink::default());
    let mut frame = vec![0.0_f32; usize::from(options.channels)];
    let mut phase = 0.0_f32;
    let step = core::f32::consts::TAU * options.tone_hz / options.sample_rate as f32;
    for index in 0..total_frames {
        let value = libm::sinf(phase) * TEST_TONE_AMPLITUDE;
        frame.fill(value);
        let _ = sender.push_frame(&frame);
        phase = (phase + step) % core::f32::consts::TAU;
        if (index + 1) % u64::try_from(options.drain_batch.max(1)).unwrap_or(1) == 0 {
            while drain
                .pump(options.drain_batch)
                .map_err(|error| RecordError::Io(error.to_string()))?
                > 0
            {}
        }
    }
    let pushed = sender.pushed_frames();
    let dropped = sender.dropped_frames();

    loop {
        let written = drain
            .pump(options.drain_batch)
            .map_err(|error| RecordError::Io(error.to_string()))?;
        if written == 0 {
            break;
        }
    }
    let frames_written = drain.frames_written();
    let sink = drain.into_inner();

    let mut rng = DeterministicDitherRng::new(1);
    let quantized: Vec<i32> = sink
        .samples
        .iter()
        .map(|sample| quantize_i24(*sample, &mut rng))
        .collect();
    let buffer = PcmBuffer::Int24(quantized);
    let format = PcmFormat::integer(options.channels, options.sample_rate, 24);
    write_plain_wav(path, &format, &buffer)
        .map_err(|error| RecordError::Write(error.to_string()))?;

    let bytes = std::fs::metadata(path)
        .map_err(|error| RecordError::Io(error.to_string()))?
        .len();
    Ok(RecordReport {
        path: path.to_path_buf(),
        frames: frames_written,
        pushed,
        dropped,
        bytes,
        bits: 24,
        source: SOURCE_LABEL.to_owned(),
        start_tick: None,
        audio_clips_skipped: Vec::new(),
        gaps: RecordGaps::default(),
        backend: InputBackendHealth::default(),
        capture: CaptureHealth::default(),
        additional_takes: Vec::new(),
        per_track_paths: std::collections::BTreeMap::new(),
    })
}

/// ⭐ **录音会话的默认落盘路径**（`[ARCH-REC-001]`）。
#[must_use]
pub fn default_record_path() -> PathBuf {
    std::env::var_os("YEBAN_UI_RECORD_WAV_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("ui-record.wav"))
}

/// Generates a unique WAV take path under `base_dir` so interactive UI takes
/// never silently overwrite an earlier recording (including dangling symlinks).
#[must_use]
pub fn unique_record_take_path(base_dir: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let pid = std::process::id();
    for _ in 0..1024 {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = base_dir.join(format!("ui-record-{ms}-{pid}-{seq}.wav"));
        if candidate.symlink_metadata().is_err() {
            return candidate;
        }
    }
    base_dir.join(format!("ui-record-{ms}-{pid}-fallback.wav"))
}

/// ⭐ **一次录音会话用到的参数**（路径 ＋ 建环参数）—— 任务单 `#88` 的**可注入面**。
#[derive(Clone, Debug, PartialEq)]
pub struct RecordPlan {
    /// 落盘路径。
    pub path: PathBuf,
    /// 建环参数（声道数 / 采样率 / 环容量 / 抽取批）。
    pub options: RecordOptions,
}

impl RecordPlan {
    /// ⭐ **产品那一条**：默认路径（[`default_record_path`]）＋ 默认参数。
    #[must_use]
    pub fn production() -> Self {
        Self {
            path: default_record_path(),
            options: RecordOptions::default(),
        }
    }
}

/// ⭐ **T-FIX-2005294：一次录音会话的 punch 门控 ＋ 循环轮换**（帧口径）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordGate {
    /// punch-in 之前不推入录音环的帧数（从捕获起点算；`None` = 无门控）。
    pub punch_in_frames: Option<u64>,
    /// 捕获到此帧数即自动收尾本遍 take（`None` = 不自动收尾，等用户停录）。
    pub punch_out_frames: Option<u64>,
    /// 每遍 take 的帧长（循环跨度；`None` = 单遍，不轮换）。
    pub take_span_frames: Option<u64>,
    /// 首遍 take 的帧长（起录 tick 不在循环起点时，第一遍只到循环尾）。
    pub first_take_span_frames: Option<u64>,
    /// 循环起点 tick（第 2 遍起的 `start_tick`；`None` = 不轮换时无意义）。
    pub loop_start_tick: Option<u64>,
}

impl RecordGate {
    /// ⭐ **第 `index` 遍 take 的落盘路径**（`index == 0` ⇒ 主路径原样）。
    #[must_use]
    pub fn take_path(base: &Path, index: usize) -> PathBuf {
        if index == 0 {
            return base.to_path_buf();
        }
        let stem = base.file_stem().map_or_else(
            || "take".to_owned(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        let file_name = match base.extension() {
            Some(ext) => format!("{stem}-take-{}.{}", index + 1, ext.to_string_lossy()),
            None => format!("{stem}-take-{}", index + 1),
        };
        base.with_file_name(file_name)
    }
}

/// ⭐ **设备输入源**（`[ARCH-REC-001]` 的"音频线程直接从声卡物理输入捕获 PCM 流"那一半）。
pub trait InputSource {
    /// 声道数。⭐ **它是权威**：调用方（[`Recorder`]）以它为准建环 / 切块 / 写 WAV 头 ——
    fn channels(&self) -> u16;
    /// 取下一块交错样本。返回填进去的**帧**数。
    fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize;
    /// ⭐ **T-FIX-759 健康读数**：输入后端（设备流）的累计错误计数。
    fn backend_health(&self) -> InputBackendHealth {
        InputBackendHealth::default()
    }
    /// ⭐ **如实文案**：落进 [`RecordReport::source`] ⇒ "这条录音是从哪来的"可读、可判。
    fn label(&self) -> &'static str {
        "input-source(unlabelled)"
    }

    /// ⭐ **捕获健康读数**（T-FIX-538）：源自己知道的重建次数与失败原因。
    fn capture_health(&self) -> CaptureHealth {
        CaptureHealth::default()
    }
}

/// ⭐ **静音源**（⭐ 任务单 `#88` 起：产品的**显式**静音腿，⛔ 不再是默认）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SilenceSource {
    /// 声道数。
    pub channels: u16,
}

impl InputSource for SilenceSource {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize {
        let want = frames.saturating_mul(usize::from(self.channels.max(1)));
        let fill = want.min(out.len());
        out[..fill].fill(0.0);
        fill / usize::from(self.channels.max(1))
    }

    fn label(&self) -> &'static str {
        crate::record_device::SilenceFactory::LABEL
    }
}

/// ⭐ **确定性斜坡源**（⭐ 判据用）：`sample[frame] = (frame - half) * step`，**居中**。
#[derive(Debug, Clone, Copy)]
pub struct RampSource {
    /// 声道数。
    pub channels: u16,
    /// 归一化步长（⭐ 管道吃 `[-1, 1]`）。
    pub step: f32,
    /// 已产出的**帧**数（⭐ 让斜坡可复算：判据按同一个公式算预期）。
    pub produced: u64,
}

impl InputSource for RampSource {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize {
        let channels = usize::from(self.channels.max(1));
        let want = frames.saturating_mul(channels);
        let fill = want.min(out.len());
        let whole = fill / channels;
        for index in 0..whole {
            let frame = self.produced + index as u64;
            let value = frame as f32 * self.step;
            out[index * channels..(index + 1) * channels].fill(value);
        }
        self.produced += whole as u64;
        whole
    }

    fn label(&self) -> &'static str {
        "injected-ramp-source"
    }
}

/// ⭐ **预备拍长度（帧）** —— ⛔ 不靠墙钟，**算出**：
#[must_use]
pub fn count_in_frames(project: &yeban_model::YebanProjectV1, sample_rate: u32) -> u64 {
    let bars = u64::from(project.transport.count_in_bars);
    if bars == 0 {
        return 0;
    }
    let beats = bars.saturating_mul(u64::from(project.time_signature.numerator));
    let denominator = f64::from(project.time_signature.denominator);
    let bpm = if project.bpm.is_finite() && project.bpm > 0.0 {
        project.bpm
    } else {
        120.0
    };
    let seconds = (beats as f64) * (4.0 / denominator) * 60.0 / bpm;
    (seconds * f64::from(sample_rate)) as u64
}

/// ⭐ **预备拍的 tick 长度**（T-FIX-239，[`count_in_frames`] 的 tick 孪生）：
#[must_use]
pub fn count_in_ticks(project: &yeban_model::YebanProjectV1) -> u64 {
    let bars = u64::from(project.transport.count_in_bars);
    if bars == 0 {
        return 0;
    }
    let denominator = u64::from(project.time_signature.denominator);
    let ticks_per_beat = (4 * yeban_model::PPQ) / denominator;
    bars.saturating_mul(u64::from(project.time_signature.numerator))
        .saturating_mul(ticks_per_beat)
}

/// ⭐ **一次录音会话**（⭐ 按钮背后的那一件事）。
#[derive(Debug, Default)]
pub struct Recorder {
    /// 当前会话（`None` ⇒ 没在录）。
    session: Option<RecorderSession>,
    /// ⭐ **从设备源拉到的帧数**（⛔ 与"推入环的帧数"不同）：⭐ 预备拍期间**照拉**，故它
    last_pulled: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// ⭐ **整帧成功推入的帧数**（任务单 `#88` 修）：**两条生产路共用**同一个计数器 ——
    pushed_frames: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// ⭐ **因环满被丢弃的帧数**（本模块的**帧**级口径，同一条路共用）。
    dropped_frames: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// ⭐ **T-FIX-508**：输入源连续 0 帧/失效的**一次性**失败槽。
    input_failure: std::sync::Arc<std::sync::Mutex<Option<RecordError>>>,
    /// ⭐ **T-FIX-2005294**：工作线程在 punch-out 边界**自动收尾**本遍的标志。
    take_ended: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// ⭐ **T-FIX-2005294**：工作线程的返回值（多遍 sink ＋ 缺口 ＋ 后端健康 ＋ 捕获健康）。
type RecordWorkerOutput = (
    Vec<TakeSpool>,
    RecordGaps,
    InputBackendHealth,
    CaptureHealth,
);

#[derive(Debug)]
struct RecorderSession {
    /// 生产端（⭐ 共享：工人线程从**设备源**拉块喂它，`push_block` 也可直接推）。
    sender: std::sync::Arc<std::sync::Mutex<yeban_engine::record::RecordSender>>,
    /// 停止信号（工作线程每轮检查）。
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 工作线程（停录时收尸）。返回多遍 sink（`TakeRotatingSink::finish`；
    worker: Option<std::thread::JoinHandle<RecordWorkerOutput>>,
    /// ⭐ **T-FIX-2005294**：本次会话的门控（落盘时按它定多遍路径与起录 tick）。
    gate: RecordGate,
    /// 这次录音的落盘路径。
    path: PathBuf,
    /// 建环参数（落盘时要同一组）。
    options: RecordOptions,
    /// ⭐ **这次会话实际的声道数**（= `source.channels()`，⛔ 不是请求值）：切块与 WAV 头都用它。
    channels: u16,
    /// ⭐ 源的**如实**文案（起录时从 `InputSource::label` 取一次 ⇒ 落进报告的 `source=`）。
    source_label: &'static str,
    /// ⭐ 捕获开始的走带 tick（T-FIX-239）：调用方在起录时给的
    start_tick: Option<u64>,
    /// ⭐ T-FIX-1909：本次会话的预备拍总帧数（UI 据此算剩余，⛔ 不靠猜）。
    count_in_frames: u64,
    /// ⭐ T-FIX-1909：工作线程是否已越过预备拍；UI 据此立即切换状态。
    recording_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// ⭐ **T-FIX-2005294**：工作线程是否已打开 punch 捕获（punch-in 之后）。
    capture_open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// ⭐ T-FIX-1909：工作线程持续发布的实时缺口快照（与停录报告同口径）。
    live_gaps: std::sync::Arc<std::sync::Mutex<RecordGaps>>,
}

impl Recorder {
    /// ⭐ 空会话（⛔ 不起线程）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// ⭐ **从设备源拉到的帧数**（⭐ 含预备拍期间拉的：那一段**只拉不推**）。
    #[must_use]
    pub fn pulled_frames(&self) -> u64 {
        self.last_pulled.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 是否正在录。
    #[must_use]
    pub fn is_recording(&self) -> bool {
        self.session.is_some()
    }

    /// ⭐ **T-FIX-508**：工作线程是否已判定输入源停止送帧。
    #[must_use]
    pub fn input_failure(&self) -> Option<RecordError> {
        self.input_failure.lock().ok().and_then(|slot| slot.clone())
    }

    /// ⭐ **T-FIX-2005294：工作线程是否已在 punch-out 边界自动收尾本遍**。
    #[must_use]
    pub fn take_ended(&self) -> bool {
        self.take_ended.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// ⭐ **T-FIX-1909：录音中的实时状态**（预备拍剩余 ＋ 实时缺口）。
    #[must_use]
    pub fn live_status(&self) -> Option<RecordLiveStatus> {
        let session = self.session.as_ref()?;
        let pulled = self.last_pulled.load(std::sync::atomic::Ordering::Relaxed);
        let recording_started = session
            .recording_started
            .load(std::sync::atomic::Ordering::Relaxed);
        let gaps = session
            .live_gaps
            .lock()
            .map_or_else(|_| RecordGaps::default(), |gaps| *gaps);
        Some(RecordLiveStatus {
            count_in_total_frames: session.count_in_frames,
            count_in_remaining_frames: if recording_started {
                0
            } else {
                session.count_in_frames.saturating_sub(pulled)
            },
            recording_started,
            capture_open: session
                .capture_open
                .load(std::sync::atomic::Ordering::Relaxed),
            gaps,
        })
    }

    /// ⭐ **经工厂缝起录**（任务单 `#88`）：源**只能**由
    pub fn start_with_factory(
        &mut self,
        path: &Path,
        options: &RecordOptions,
        factory: &dyn crate::record_device::InputSourceFactory,
        count_in_frames: u64,
        start_tick: Option<u64>,
    ) -> Result<(), RecordError> {
        let source = factory.open(options).map_err(RecordError::Source)?;
        self.start(path, options, source, count_in_frames, start_tick)
    }

    /// ⭐ **起录**。已有一场会话在手 ⇒ 返回错误（⛔ 不静默覆盖）。
    pub fn start(
        &mut self,
        path: &Path,
        options: &RecordOptions,
        source: Box<dyn InputSource + Send>,
        count_in_frames: u64,
        start_tick: Option<u64>,
    ) -> Result<(), RecordError> {
        self.start_gated(
            path,
            options,
            source,
            count_in_frames,
            start_tick,
            RecordGate::default(),
        )
    }

    /// ⭐ **T-FIX-2005294：经工厂缝起录（带 punch 门控 ＋ 循环轮换）**。
    pub fn start_gated_with_factory(
        &mut self,
        path: &Path,
        options: &RecordOptions,
        factory: &dyn crate::record_device::InputSourceFactory,
        count_in_frames: u64,
        start_tick: Option<u64>,
        gate: RecordGate,
    ) -> Result<(), RecordError> {
        let source = factory.open(options).map_err(RecordError::Source)?;
        self.start_gated(path, options, source, count_in_frames, start_tick, gate)
    }

    /// ⭐ **T-FIX-2005294：带门控的起录**（见 [`RecordGate`]）。
    pub fn start_gated(
        &mut self,
        path: &Path,
        options: &RecordOptions,
        mut source: Box<dyn InputSource + Send>,
        count_in_frames: u64,
        start_tick: Option<u64>,
        gate: RecordGate,
    ) -> Result<(), RecordError> {
        if self.session.is_some() {
            return Err(RecordError::Invalid("已经有一次录音在进行".to_owned()));
        }
        if options.channels == 0 || options.capacity_frames == 0 || options.drain_batch == 0 {
            return Err(RecordError::Invalid(
                "声道数 / 环容量 / 抽取批大小都必须大于 0".to_owned(),
            ));
        }
        if gate.take_span_frames == Some(0) || gate.first_take_span_frames == Some(0) {
            return Err(RecordError::Invalid(
                "循环 take 跨度必须大于 0 帧".to_owned(),
            ));
        }
        let src_channels = source.channels().max(1);
        let multi_route = options.track_routes.len() > 1;
        let input_route = if multi_route {
            None
        } else {
            options.input_route
        };
        let channels = input_route.map(|r| r.width.max(1)).unwrap_or(src_channels);
        let (sender, receiver) = record_channel(options.capacity_frames, channels);
        if let Ok(mut slot) = self.input_failure.lock() {
            *slot = None;
        }
        self.take_ended
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let input_failure_worker = std::sync::Arc::clone(&self.input_failure);
        let sender = std::sync::Arc::new(std::sync::Mutex::new(sender));
        let sender_worker = std::sync::Arc::clone(&sender);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_worker = std::sync::Arc::clone(&stop);
        let batch = options.drain_batch.max(1);
        let block_frames = batch;
        let mut block = vec![0.0_f32; block_frames.saturating_mul(usize::from(src_channels))];
        let pulled = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let pulled_worker = std::sync::Arc::clone(&pulled);
        self.last_pulled = std::sync::Arc::clone(&pulled);
        let recording_started =
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(count_in_frames == 0));
        let recording_started_worker = std::sync::Arc::clone(&recording_started);
        let capture_open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            gate.punch_in_frames.is_none(),
        ));
        let capture_open_worker = std::sync::Arc::clone(&capture_open);
        let take_ended_worker = std::sync::Arc::clone(&self.take_ended);
        let live_gaps = std::sync::Arc::new(std::sync::Mutex::new(RecordGaps::default()));
        let live_gaps_worker = std::sync::Arc::clone(&live_gaps);
        let pushed = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let pushed_worker = std::sync::Arc::clone(&pushed);
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let dropped_worker = std::sync::Arc::clone(&dropped);
        self.pushed_frames = std::sync::Arc::clone(&pushed);
        self.dropped_frames = std::sync::Arc::clone(&dropped);
        let source_label = source.label();
        let sample_rate = options.sample_rate;
        let worker = std::thread::spawn(move || {
            let first_span = gate
                .first_take_span_frames
                .or(gate.take_span_frames)
                .unwrap_or(u64::MAX);
            let span = gate.take_span_frames.unwrap_or(u64::MAX);
            let sink = match TakeRotatingSink::new(first_span, span, channels) {
                Ok(sink) => sink,
                Err(error) => {
                    if let Ok(mut slot) = input_failure_worker.lock() {
                        *slot = Some(RecordError::Io(format!("创建录音临时文件失败：{error}")));
                    }
                    return (
                        Vec::new(),
                        RecordGaps::default(),
                        InputBackendHealth::default(),
                        CaptureHealth::default(),
                    );
                }
            };
            let mut drain = RecordDrain::new(receiver, sink);
            let mut gap_meter = InputGapMeter::new(sample_rate);
            let sender = sender_worker;
            let mut recording = count_in_frames == 0;
            let mut capture_open = gate.punch_in_frames.is_none();
            let punch_in_frames = gate
                .punch_in_frames
                .map(|frames| frames.saturating_add(count_in_frames));
            let punch_out_frames = gate
                .punch_out_frames
                .map(|frames| frames.saturating_add(count_in_frames));
            let mut pulled_so_far: u64 = 0;
            let mut backend_health = InputBackendHealth::default();
            let mut next_backend_poll = std::time::Instant::now();
            let capture_started = std::time::Instant::now();
            let mut stall_since: Option<std::time::Instant> = None;
            let mut stalled_ms: u64 = 0;
            let mut warned_at_ms: u64 = 0;
            let mut zero_since: Option<std::time::Instant> = None;
            while !stop_worker.load(std::sync::atomic::Ordering::Relaxed) {
                let now = std::time::Instant::now();
                if now >= next_backend_poll {
                    let snapshot = source.backend_health();
                    backend_health.merge(snapshot);
                    if snapshot.endpoint_losses > 0 {
                        let reason = format!(
                            "输入源 `{source_label}` 后端报告端点失效 {} 次（首类 kind={}）；\
                             流已不可用，停止录音，不落短 WAV",
                            snapshot.endpoint_losses,
                            snapshot
                                .first_kind
                                .map_or_else(|| "<none>".to_owned(), |kind| kind.to_string())
                        );
                        eprintln!("[yeban-app] T-FIX-759 backend-health: {reason}");
                        if let Ok(mut slot) = input_failure_worker.lock() {
                            *slot = Some(RecordError::InputLost(reason));
                        }
                        break;
                    }
                    next_backend_poll = now + std::time::Duration::from_millis(50);
                }
                let frames = source.next_block(block_frames, &mut block);
                let now = std::time::Instant::now();
                if frames == 0 {
                    let since = *stall_since.get_or_insert(now);
                    let stalled = stalled_ms.saturating_add(elapsed_ms(now, since));
                    if recording
                        && stalled >= CAPTURE_STALL_WARN_MS
                        && stalled.saturating_sub(warned_at_ms) >= CAPTURE_STALL_WARN_REPEAT_MS
                    {
                        eprintln!(
                            "RECORD-CAPTURE state=stalled no-frames-ms={stalled} \
wall-ms={} frames={}",
                            elapsed_ms(now, capture_started),
                            pulled_so_far,
                        );
                        warned_at_ms = stalled;
                    }
                    let zero = *zero_since.get_or_insert_with(std::time::Instant::now);
                    if zero.elapsed() >= INPUT_STALL_TIMEOUT {
                        let reason = format!(
                            "输入源 `{source_label}` 连续 {} ms 返回 0 帧（设备可能被拔掉、\
                             音频服务重启或后端流失效）",
                            zero.elapsed().as_millis()
                        );
                        eprintln!(
                            "[yeban-app] T-FIX-508 input-watchdog: {reason} ⇒ 停止录音，不落短 WAV"
                        );
                        if let Ok(mut slot) = input_failure_worker.lock() {
                            *slot = Some(RecordError::InputLost(reason));
                        }
                        break;
                    }
                } else {
                    if let Some(since) = stall_since.take() {
                        stalled_ms = stalled_ms.saturating_add(elapsed_ms(now, since));
                    }
                    zero_since = None;
                    let block_start = pulled_so_far;
                    pulled_so_far = pulled_so_far.saturating_add(frames as u64);
                    pulled_worker.store(pulled_so_far, std::sync::atomic::Ordering::Relaxed);
                    let mut block_offset = 0usize;
                    if !recording && pulled_so_far >= count_in_frames {
                        block_offset = usize::try_from(count_in_frames.saturating_sub(block_start))
                            .unwrap_or(frames)
                            .min(frames);
                        recording = true;
                        recording_started_worker.store(true, std::sync::atomic::Ordering::Relaxed);
                        gap_meter = InputGapMeter::new(sample_rate);
                        if let Ok(mut live) = live_gaps_worker.lock() {
                            *live = RecordGaps::default();
                        }
                    }
                    if !capture_open
                        && let Some(punch_in) = punch_in_frames
                        && pulled_so_far >= punch_in
                    {
                        block_offset = block_offset.max(
                            usize::try_from(punch_in.saturating_sub(block_start))
                                .unwrap_or(frames)
                                .min(frames),
                        );
                        capture_open = true;
                        capture_open_worker.store(true, std::sync::atomic::Ordering::Relaxed);
                        gap_meter = InputGapMeter::new(sample_rate);
                        if let Ok(mut live) = live_gaps_worker.lock() {
                            *live = RecordGaps::default();
                        }
                    }
                    if recording
                        && capture_open
                        && let Ok(mut sender) = sender.lock()
                    {
                        let mut frames_to_push = frames.saturating_sub(block_offset);
                        if let Some(punch_out) = punch_out_frames {
                            let pushed_start = block_start.saturating_add(block_offset as u64);
                            let remaining = punch_out.saturating_sub(pushed_start);
                            frames_to_push =
                                frames_to_push.min(usize::try_from(remaining).unwrap_or(0));
                        }
                        let skip_samples = block_offset.saturating_mul(usize::from(src_channels));
                        let samples = frames_to_push.saturating_mul(usize::from(src_channels));
                        let routed_buf;
                        let slice_to_push = if let Some(route) = input_route {
                            routed_buf = deinterleave_block_for_route(
                                &block[skip_samples..skip_samples + samples],
                                usize::from(src_channels),
                                &route,
                            );
                            routed_buf.as_slice()
                        } else {
                            &block[skip_samples..skip_samples + samples]
                        };
                        let accepted = yeban_engine::record::push_input_block(
                            &mut sender,
                            slice_to_push,
                            channels,
                        );
                        pushed_worker
                            .fetch_add(accepted as u64, std::sync::atomic::Ordering::Relaxed);
                        dropped_worker.fetch_add(
                            frames_to_push.saturating_sub(accepted) as u64,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        gap_meter.observe(std::time::Instant::now(), pulled_so_far);
                        if let Ok(mut live) = live_gaps_worker.lock() {
                            *live = gap_meter.snapshot();
                        }
                    }
                    if let Some(punch_out) = punch_out_frames
                        && pulled_so_far >= punch_out
                    {
                        take_ended_worker.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                }
                let _ = drain.pump(batch);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            backend_health.merge(source.backend_health());
            if let Some(since) = stall_since.take() {
                stalled_ms =
                    stalled_ms.saturating_add(elapsed_ms(std::time::Instant::now(), since));
            }
            loop {
                match drain.pump(batch) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            let final_gaps = gap_meter.finish();
            if let Ok(mut live) = live_gaps_worker.lock() {
                *live = final_gaps;
            }
            let mut health = source.capture_health();
            health.wall_ms = elapsed_ms(std::time::Instant::now(), capture_started);
            health.stalled_ms = stalled_ms;
            let takes = drain.into_inner().finish().unwrap_or_default();
            (takes, final_gaps, backend_health, health)
        });
        self.session = Some(RecorderSession {
            sender,
            stop,
            worker: Some(worker),
            path: path.to_path_buf(),
            options: options.clone(),
            channels,
            source_label,
            start_tick,
            count_in_frames,
            recording_started,
            capture_open,
            live_gaps,
            gate,
        });
        Ok(())
    }

    /// ⭐ **推一块交错样本**（音频线程那一半）。返回被接受的**帧**数。
    pub fn push_block(&mut self, block: &[f32]) -> usize {
        let session = some_or_return!(self.session.as_mut(), 0);
        let channels = session.channels.max(1);
        let mut sender = ok_or_return!(session.sender.lock(), 0);
        let accepted = yeban_engine::record::push_input_block(&mut sender, block, channels);
        self.pushed_frames
            .fetch_add(accepted as u64, std::sync::atomic::Ordering::Relaxed);
        let attempted = block.len() / usize::from(channels);
        self.dropped_frames.fetch_add(
            attempted.saturating_sub(accepted) as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        accepted
    }

    /// ⭐ **停录并落盘**。返回报告；⛔ 没在录 ⇒ 返回错误（⛔ 不假装成功）。
    pub fn stop(&mut self) -> Result<RecordReport, RecordError> {
        self.stop_async()?.wait()
    }

    /// ⭐ **停录并交回一个可轮询的后台落盘任务**（T-FIX-430）。
    pub fn stop_async(&mut self) -> Result<RecordLanding, RecordError> {
        let mut session = self
            .session
            .take()
            .ok_or_else(|| RecordError::Invalid("没有正在进行的录音".to_owned()))?;
        session
            .stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let (sinks, gaps, backend, capture) = match session.worker.take() {
            Some(handle) => handle
                .join()
                .map_err(|_| RecordError::Invalid("录音线程 panic".to_owned()))?,
            None => (
                Vec::new(),
                RecordGaps::default(),
                InputBackendHealth::default(),
                CaptureHealth::default(),
            ),
        };
        if let Some(error) = self.input_failure() {
            return Err(error);
        }
        let pushed = self
            .pushed_frames
            .load(std::sync::atomic::Ordering::Relaxed);
        let dropped = self
            .dropped_frames
            .load(std::sync::atomic::Ordering::Relaxed);
        let handle = std::thread::spawn(move || {
            land_sink(sinks, session, pushed, dropped, gaps, backend, capture)
        });
        Ok(RecordLanding {
            handle: Some(handle),
        })
    }
}

/// ⭐ **后台落盘任务句柄**（T-FIX-430）：[`Recorder::stop_async`] 返回它，UI 轮询 `try_take`。
#[derive(Debug)]
pub struct RecordLanding {
    handle: Option<std::thread::JoinHandle<Result<RecordReport, RecordError>>>,
}

impl RecordLanding {
    /// 非阻塞轮询：后台落盘**已结束**则 join 取走结果返回 `Some`；还在写返回 `None`。
    #[must_use]
    pub fn try_take(&mut self) -> Option<Result<RecordReport, RecordError>> {
        let handle = self.handle.as_ref()?;
        if !handle.is_finished() {
            return None;
        }
        self.handle.take().map(|handle| {
            handle
                .join()
                .unwrap_or_else(|_| Err(RecordError::Invalid("落盘线程 panic".to_owned())))
        })
    }

    /// 阻塞等到落盘结束（同步口径 [`Recorder::stop`] 用）。已被 `try_take` 取走 ⇒ 返回错误。
    pub fn wait(self) -> Result<RecordReport, RecordError> {
        match self.handle {
            Some(handle) => handle
                .join()
                .unwrap_or_else(|_| Err(RecordError::Invalid("落盘线程 panic".to_owned()))),
            None => Err(RecordError::Invalid("落盘任务已取走".to_owned())),
        }
    }
}

/// 后台线程主体：量化整段 sink ＋ 一次落盘 ＋ 读文件大小，组装报告（T-FIX-430 从 `stop` 搬来）。
fn per_track_take_path(base_path: &Path, track_id: yeban_model::EntityId) -> PathBuf {
    let parent = base_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = base_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("take");
    let ext = base_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("wav");
    let short_id = track_id.to_canonical_string();
    let suffix = short_id
        .get(short_id.len().saturating_sub(8)..)
        .unwrap_or(short_id.as_str());
    parent.join(format!("{stem}-trk-{suffix}.{ext}"))
}

fn write_take_wav_routed(
    path: &std::path::Path,
    src_channels: u16,
    route: Option<&ChannelRoute>,
    sample_rate: u32,
    take: &mut TakeSpool,
) -> Result<(), RecordError> {
    use std::io::{BufWriter, Read as _};
    take.rewind()
        .map_err(|error| RecordError::Io(error.to_string()))?;
    let out_channels = route.map_or(src_channels, |r| r.width.max(1));
    let file_name = path
        .file_name()
        .ok_or_else(|| RecordError::Io("录音目标路径没有文件名".to_owned()))?;
    let mut temp_name = std::ffi::OsString::from(file_name);
    temp_name.push(format!(
        ".yeban.tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let temp_path = path.with_file_name(temp_name);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|error| RecordError::Io(error.to_string()))?;
    let spec = hound::WavSpec {
        channels: out_channels,
        sample_rate,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let result = (|| -> Result<(), RecordError> {
        let mut writer = hound::WavWriter::new(BufWriter::new(file), spec)
            .map_err(|error| RecordError::Write(error.to_string()))?;
        let mut rng = DeterministicDitherRng::new(1);
        let src_ch = usize::from(src_channels.max(1));
        let frame_bytes = src_ch.saturating_mul(4);
        let chunk_frames = (1 << 16) / src_ch.max(1);
        let mut bytes = vec![0_u8; chunk_frames.max(1).saturating_mul(frame_bytes)];
        let mut carry = Vec::<u8>::new();
        let mut samples_buf = Vec::<f32>::new();
        loop {
            let read = take
                .file
                .get_mut()
                .read(&mut bytes)
                .map_err(|error| RecordError::Io(error.to_string()))?;
            if read == 0 {
                break;
            }
            carry.extend_from_slice(&bytes[..read]);
            let whole_bytes = carry.len() - carry.len() % frame_bytes;
            if whole_bytes == 0 {
                continue;
            }
            samples_buf.clear();
            samples_buf.reserve(whole_bytes / 4);
            let (chunks, _) = carry[..whole_bytes].as_chunks::<4>();
            for chunk in chunks {
                samples_buf.push(f32::from_le_bytes(*chunk));
            }
            carry.drain(..whole_bytes);
            if let Some(route) = route {
                let routed = deinterleave_block_for_route(&samples_buf, src_ch, route);
                for sample in routed {
                    writer
                        .write_sample(quantize_i24(sample, &mut rng))
                        .map_err(|error| RecordError::Write(error.to_string()))?;
                }
            } else {
                for &sample in &samples_buf {
                    writer
                        .write_sample(quantize_i24(sample, &mut rng))
                        .map_err(|error| RecordError::Write(error.to_string()))?;
                }
            }
        }
        writer
            .finalize()
            .map_err(|error| RecordError::Write(error.to_string()))?;
        let handle = std::fs::OpenOptions::new()
            .write(true)
            .open(&temp_path)
            .map_err(|error| RecordError::Io(error.to_string()))?;
        handle
            .sync_all()
            .map_err(|error| RecordError::Io(error.to_string()))?;
        std::fs::rename(&temp_path, path).map_err(|error| RecordError::Io(error.to_string()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

fn land_sink(
    sinks: Vec<TakeSpool>,
    session: RecorderSession,
    pushed: u64,
    dropped: u64,
    gaps: RecordGaps,
    backend: InputBackendHealth,
    capture: CaptureHealth,
) -> Result<RecordReport, RecordError> {
    let mut reports: Vec<RecordReport> = Vec::with_capacity(sinks.len());
    let mut per_track_paths: std::collections::BTreeMap<yeban_model::EntityId, Vec<PathBuf>> =
        std::collections::BTreeMap::new();
    let multi_routes = if session.options.track_routes.len() > 1 {
        Some(session.options.track_routes.as_slice())
    } else {
        None
    };
    for sink in sinks.into_iter() {
        let frames = sink.frames;
        if frames == 0 {
            continue;
        }
        let take_index = reports.len();
        let base_path = RecordGate::take_path(&session.path, take_index);
        let mut sink = sink;
        let path = if let Some(routes) = multi_routes {
            let mut first_path: Option<PathBuf> = None;
            for route in routes {
                let track_path = per_track_take_path(&base_path, route.track_id);
                write_take_wav_routed(
                    &track_path,
                    session.channels,
                    Some(route),
                    session.options.sample_rate,
                    &mut sink,
                )?;
                per_track_paths
                    .entry(route.track_id)
                    .or_default()
                    .push(track_path.clone());
                if first_path.is_none() {
                    first_path = Some(track_path);
                }
            }
            first_path.unwrap_or(base_path)
        } else {
            write_take_wav_routed(
                &base_path,
                session.channels,
                None,
                session.options.sample_rate,
                &mut sink,
            )?;
            base_path
        };
        let bytes = std::fs::metadata(&path)
            .map_err(|error| RecordError::Io(error.to_string()))?
            .len();
        let start_tick = if take_index == 0 {
            session.start_tick
        } else {
            session.gate.loop_start_tick.or(session.start_tick)
        };
        reports.push(RecordReport {
            path,
            frames,
            pushed: if take_index == 0 { pushed } else { frames },
            dropped: if take_index == 0 { dropped } else { 0 },
            bytes,
            bits: 24,
            source: session.source_label.to_owned(),
            start_tick,
            audio_clips_skipped: Vec::new(),
            gaps,
            backend,
            capture: capture.clone(),
            additional_takes: Vec::new(),
            per_track_paths: std::collections::BTreeMap::new(),
        });
    }
    let mut reports_iter = reports.into_iter();
    let Some(mut main) = reports_iter.next() else {
        let path = session.path.clone();
        let buffer = PcmBuffer::Int24(Vec::new());
        let format = PcmFormat::integer(session.channels, session.options.sample_rate, 24);
        write_plain_wav(&path, &format, &buffer)
            .map_err(|error| RecordError::Write(error.to_string()))?;
        let bytes = std::fs::metadata(&path)
            .map_err(|error| RecordError::Io(error.to_string()))?
            .len();
        return Ok(RecordReport {
            path,
            frames: 0,
            pushed,
            dropped,
            bytes,
            bits: 24,
            source: session.source_label.to_owned(),
            start_tick: session.start_tick,
            audio_clips_skipped: Vec::new(),
            gaps,
            backend,
            capture,
            additional_takes: Vec::new(),
            per_track_paths: std::collections::BTreeMap::new(),
        });
    };
    main.additional_takes = reports_iter.collect();
    main.per_track_paths = per_track_paths;
    Ok(main)
}

/// ⭐ **录一段由调用方给出的帧源**（`[ARCH-REC-001]` 的"可注入源"入口）。
pub fn record_frames<F>(
    path: &Path,
    options: &RecordOptions,
    mut frame_value: F,
) -> Result<RecordReport, RecordError>
where
    F: FnMut(u64) -> f32,
{
    let total_frames = record_total_frames(options)?;
    if options.channels == 0 || options.capacity_frames == 0 || options.drain_batch == 0 {
        return Err(RecordError::Invalid(
            "声道数 / 环容量 / 抽取批大小都必须大于 0".to_owned(),
        ));
    }
    let (mut sender, receiver) = record_channel(options.capacity_frames, options.channels);
    let mut drain = RecordDrain::new(receiver, SampleSink::default());
    let mut frame = vec![0.0_f32; usize::from(options.channels)];
    for index in 0..total_frames {
        let value = frame_value(index);
        frame.fill(value);
        let _ = sender.push_frame(&frame);
        if (index + 1) % u64::try_from(options.drain_batch.max(1)).unwrap_or(1) == 0 {
            while drain
                .pump(options.drain_batch)
                .map_err(|error| RecordError::Io(error.to_string()))?
                > 0
            {}
        }
    }
    let pushed = sender.pushed_frames();
    let dropped = sender.dropped_frames();
    loop {
        let written = drain
            .pump(options.drain_batch)
            .map_err(|error| RecordError::Io(error.to_string()))?;
        if written == 0 {
            break;
        }
    }
    let frames_written = drain.frames_written();
    let sink = drain.into_inner();
    let mut rng = DeterministicDitherRng::new(1);
    let quantized: Vec<i32> = sink
        .samples
        .iter()
        .map(|sample| quantize_i24(*sample, &mut rng))
        .collect();
    let buffer = PcmBuffer::Int24(quantized);
    let format = PcmFormat::integer(options.channels, options.sample_rate, 24);
    write_plain_wav(path, &format, &buffer)
        .map_err(|error| RecordError::Write(error.to_string()))?;
    let bytes = std::fs::metadata(path)
        .map_err(|error| RecordError::Io(error.to_string()))?
        .len();
    Ok(RecordReport {
        path: path.to_path_buf(),
        frames: frames_written,
        pushed,
        dropped,
        bytes,
        bits: 24,
        source: "injected-frames".to_owned(),
        start_tick: None,
        audio_clips_skipped: Vec::new(),
        gaps: RecordGaps::default(),
        backend: InputBackendHealth::default(),
        capture: CaptureHealth::default(),
        additional_takes: Vec::new(),
        per_track_paths: std::collections::BTreeMap::new(),
    })
}

/// **录"工程的声音"**：用**同一条**渲染核心（[`crate::render_core::render_project_f32_with_assets_under`]；
pub fn record_project(
    project: &yeban_model::YebanProjectV1,
    path: &Path,
    options: &RecordOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
) -> Result<RecordReport, RecordError> {
    record_project_under(project, path, options, sfz, None)
}

/// 与 [`record_project`] 相同，但**知道工程文件所在目录**（任务单 `#170`：相对 SFZ
pub fn record_project_under(
    project: &yeban_model::YebanProjectV1,
    path: &Path,
    options: &RecordOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    project_dir: Option<&Path>,
) -> Result<RecordReport, RecordError> {
    record_project_with_assets_under(project, path, options, sfz, &[], project_dir)
}

/// 同 [`record_project_under`]，并注入工程归档里的资产字节（内嵌音频片段与
/// 内嵌 SFZ 样本随录音一起渲染，与 `--export-wav` 同口径）。
pub fn record_project_with_assets_under(
    project: &yeban_model::YebanProjectV1,
    path: &Path,
    options: &RecordOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
) -> Result<RecordReport, RecordError> {
    let total_frames = record_total_frames(options)?;
    if options.channels == 0 || options.capacity_frames == 0 || options.drain_batch == 0 {
        return Err(RecordError::Invalid(
            "声道数 / 环容量 / 抽取批大小都必须大于 0".to_owned(),
        ));
    }
    let wav_options = crate::export_wav::WavExportOptions {
        container: crate::export_wav::ExportContainer::Wav,
        frames: total_frames,
        sample_rate: options.sample_rate,
        channels: usize::from(options.channels),
        seed: 1,
        use_engine_source: true,
        bit_depth: yeban_render::dither::BitDepth::Int24,
        limiter: false,
        threads: None,
        loudness: None,
        exact_range: false,
    };
    let rendered = crate::render_core::render_project_f32_with_assets_under(
        project,
        wav_options,
        sfz,
        assets,
        project_dir,
    )
    .map_err(|error| RecordError::Render(error.to_string()))?;
    let audio_clips_skipped = rendered.audio_clips_skipped.clone();
    let (samples, _frames, source_label, _digest) = (
        rendered.samples,
        rendered.frames,
        rendered.source_label,
        rendered.digest,
    );
    let (mut sender, receiver) = record_channel(options.capacity_frames, options.channels);
    let mut drain = RecordDrain::new(receiver, SampleSink::default());
    let channels = usize::from(options.channels);
    let mut frame = vec![0.0_f32; channels];
    let batch = options.drain_batch.max(1);
    for (index, chunk) in samples.chunks_exact(channels).enumerate() {
        frame.copy_from_slice(chunk);
        let _ = sender.push_frame(&frame);
        if (index + 1) % batch == 0 {
            while drain
                .pump(batch)
                .map_err(|error| RecordError::Io(error.to_string()))?
                > 0
            {}
        }
    }
    let pushed = sender.pushed_frames();
    let dropped = sender.dropped_frames();
    loop {
        let written = drain
            .pump(options.drain_batch)
            .map_err(|error| RecordError::Io(error.to_string()))?;
        if written == 0 {
            break;
        }
    }
    let frames_written = drain.frames_written();
    let sink = drain.into_inner();
    let mut rng = DeterministicDitherRng::new(1);
    let quantized: Vec<i32> = sink
        .samples
        .iter()
        .map(|sample| quantize_i24(*sample, &mut rng))
        .collect();
    let buffer = PcmBuffer::Int24(quantized);
    let format = PcmFormat::integer(options.channels, options.sample_rate, 24);
    write_plain_wav(path, &format, &buffer)
        .map_err(|error| RecordError::Write(error.to_string()))?;
    let bytes = std::fs::metadata(path)
        .map_err(|error| RecordError::Io(error.to_string()))?
        .len();
    Ok(RecordReport {
        path: path.to_path_buf(),
        frames: frames_written,
        pushed,
        dropped,
        bytes,
        bits: 24,
        source: source_label,
        start_tick: None,
        audio_clips_skipped,
        gaps: RecordGaps::default(),
        backend: InputBackendHealth::default(),
        capture: CaptureHealth::default(),
        additional_takes: Vec::new(),
        per_track_paths: std::collections::BTreeMap::new(),
    })
}

/// Per-track hardware channel slice used when de-interleaving a multi-channel
/// capture stream into distinct per-track WAV files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelRoute {
    /// Destination track identity.
    pub track_id: yeban_model::EntityId,
    /// 0-based starting hardware input channel index.
    pub start_ch: u16,
    /// Number of channels to extract (`1` = mono, `2` = stereo pair).
    pub width: u16,
}

impl ChannelRoute {
    /// Convert a model-level [`yeban_model::project::TrackInputRouting`] into a capture [`ChannelRoute`].
    #[must_use]
    pub const fn from_track_routing(
        track_id: yeban_model::EntityId,
        routing: yeban_model::project::TrackInputRouting,
    ) -> Self {
        match routing {
            yeban_model::project::TrackInputRouting::Mono { channel } => Self {
                track_id,
                start_ch: channel,
                width: 1,
            },
            yeban_model::project::TrackInputRouting::StereoPair { start_channel } => Self {
                track_id,
                start_ch: start_channel,
                width: 2,
            },
        }
    }
}

/// Extract a single route's interleaved samples from a multi-channel hardware block.
/// Out-of-range hardware channels are zero-filled so sample alignment stays exact.
#[must_use]
pub fn deinterleave_block_for_route(
    interleaved: &[f32],
    src_channels: usize,
    route: &ChannelRoute,
) -> Vec<f32> {
    if src_channels == 0 || route.width == 0 {
        return Vec::new();
    }
    let frames = interleaved.len() / src_channels;
    let start = usize::from(route.start_ch);
    let width = usize::from(route.width);
    let mut out = Vec::with_capacity(frames.saturating_mul(width));
    for frame in 0..frames {
        let base = frame * src_channels;
        for ch in 0..width {
            let src_idx = start + ch;
            out.push(if src_idx < src_channels {
                interleaved[base + src_idx]
            } else {
                0.0
            });
        }
    }
    out
}

#[cfg(test)]
mod unique_take_path_tests {
    use super::{ChannelRoute, deinterleave_block_for_route, unique_record_take_path};

    #[test]
    fn unique_record_take_path_returns_distinct_absent_paths() {
        let dir = std::env::temp_dir().join(format!("yeban-unique-take-{}", std::process::id()));
        let first = unique_record_take_path(&dir);
        let second = unique_record_take_path(&dir);
        assert_ne!(first, second, "consecutive takes must get distinct paths");
        assert!(first.symlink_metadata().is_err());
        assert!(second.symlink_metadata().is_err());
        assert_eq!(first.extension().and_then(|e| e.to_str()), Some("wav"));
        assert_eq!(second.extension().and_then(|e| e.to_str()), Some("wav"));
    }

    #[test]
    fn deinterleave_block_extracts_mono_and_stereo_pairs_aligned() {
        // 2 frames × 4 channels: [ch0, ch1, ch2, ch3]
        let buf = [1.0, 2.0, 3.0, 4.0, 10.0, 20.0, 30.0, 40.0];
        let mono_ch2 = ChannelRoute {
            track_id: yeban_model::EntityId::new(),
            start_ch: 2,
            width: 1,
        };
        assert_eq!(
            deinterleave_block_for_route(&buf, 4, &mono_ch2),
            vec![3.0, 30.0]
        );
        let stereo_2_3 = ChannelRoute {
            track_id: yeban_model::EntityId::new(),
            start_ch: 2,
            width: 2,
        };
        assert_eq!(
            deinterleave_block_for_route(&buf, 4, &stereo_2_3),
            vec![3.0, 4.0, 30.0, 40.0]
        );
        let oob = ChannelRoute {
            track_id: yeban_model::EntityId::new(),
            start_ch: 3,
            width: 2,
        };
        assert_eq!(
            deinterleave_block_for_route(&buf, 4, &oob),
            vec![4.0, 0.0, 40.0, 0.0]
        );
    }

    #[test]
    fn write_take_wav_routed_splits_channels_per_track() {
        let dir =
            std::env::temp_dir().join(format!("yeban-multitrack-split-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut spool = super::TakeSpool::new().expect("spool");
        // 4 frames × 4 channels: ch0=0.25, ch1=-0.25, ch2=0.5, ch3=-0.5
        let mut samples = Vec::new();
        for _ in 0..4 {
            samples.extend_from_slice(&[0.25_f32, -0.25_f32, 0.5_f32, -0.5_f32]);
        }
        spool.write_samples(&samples).expect("push");
        spool.frames = 4;
        let base = dir.join("take.wav");
        let t1 = yeban_model::EntityId::new();
        let t2 = yeban_model::EntityId::new();
        let r1 = ChannelRoute {
            track_id: t1,
            start_ch: 0,
            width: 1,
        };
        let r2 = ChannelRoute {
            track_id: t2,
            start_ch: 2,
            width: 2,
        };
        let p1 = super::per_track_take_path(&base, t1);
        let p2 = super::per_track_take_path(&base, t2);
        super::write_take_wav_routed(&p1, 4, Some(&r1), 48_000, &mut spool).expect("write t1");
        super::write_take_wav_routed(&p2, 4, Some(&r2), 48_000, &mut spool).expect("write t2");
        let w1 = hound::WavReader::open(&p1).expect("read p1");
        assert_eq!(w1.spec().channels, 1);
        let s1: Vec<i32> = w1.into_samples::<i32>().map(|s| s.unwrap()).collect();
        assert_eq!(s1.len(), 4);
        assert!(s1[0] > 0);
        let w2 = hound::WavReader::open(&p2).expect("read p2");
        assert_eq!(w2.spec().channels, 2);
        let s2: Vec<i32> = w2.into_samples::<i32>().map(|s| s.unwrap()).collect();
        assert_eq!(s2.len(), 8);
        assert!(s2[0] > 0 && s2[1] < 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
