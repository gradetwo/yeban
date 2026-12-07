//! 录音的**用户入口**：把一段 PCM 录成可回放的 WAV（`[ARCH-REC-001]` 的三段：建环 ⇒ 推帧 ⇒ 抽干落盘）。
//!
//! ## 数据流（三段，每一步都复用既有设施，⛔ 无旁路）
//!
//! ```text
//! ① 构造期（**唯一分配点**）：record_channel(capacity_frames, channels) -> (sender, receiver)
//! ② 生产端（红线 7 安全）：先问 sender.spare_frames() >= 1，再 push_frame(&frame)
//!                          环满 ⇒ 丢弃这一帧并**自己**计数（⛔ 不阻塞、⛔ 不 panic）
//! ③ 消费端：RecordDrain::new(receiver, SampleSink) ⇒ pump(batch)（引擎写**小端 f32**）
//!          ⇒ 量化 24-bit（TPDF 抖动）⇒ PcmBuffer::Int24 ⇒ write_plain_wav（**唯一落盘点**）
//! ```
//!
//! ## ⚠ 为什么生产端要先问 `spare_frames()`
//!
//! `RecordSender::push_frame` 的文档写明：环满时它**无法回滚** `rtrb` 已接受的样本
//! （引擎源码里的注释也说"用前置检查替代"）⇒ **盲推会留下半帧 ⇒ 声道错位**。
//! 引擎因此提供 [`RecordSender::spare_frames`]，并要求调用方"推之前先问"。
//! 本模块按该契约**整帧原子**地推，并在**帧**这一级数丢弃
//! （⚠ 引擎的 `dropped_frames()` 是**样本**级，口径不同 ⇒ 报告里的 `dropped=` 是本模块的帧级读数）。
//!
//! ## ⚠ 其它诚实登记（⛔ 不假装）
//!
//! 1. **本模块自身不做设备 I/O**：[`record_test_tone`] 的样本来源是一条**可控的内存测试音**
//!    （正弦，报告行 `source=in-memory-sine(440Hz)`）。⭐ **产品的录音键**（[`Recorder`]）
//!    从任务单 `#88` 起**不再**是"没人喂"的静音：源由
//!    [`crate::record_device::InputSourceFactory`] 给出（默认 = **真设备输入流**；
//!    显式静音腿 = `YEBAN_RECORD_SOURCE=silence`；打不开 ⇒ **响亮失败**，⛔ 不录静音）。
//! 2. **⛔ 不自写 RIFF 头**：WAV 一律交 [`yeban_render::wav::write_plain_wav`]。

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
pub const SOURCE_LABEL: &str = "in-memory-sine(440Hz)";

/// ⭐ **零帧告警阈值**（毫秒；T-FIX-538）。
///
/// 录音期间连续零帧超过这个时长 ⇒ 必须有一条可见告警（`RECORD-CAPTURE state=stalled`）
/// 并进报告（[`RecordReport::capture`]）。取值理由：正常捕获的设备块长是几十毫秒量级，
/// 1.5 s 一帧不来已经**不可能**是正常抖动；再长就会让用户以为"录到了"。
pub const CAPTURE_STALL_WARN_MS: u64 = 1_500;

/// 持续停帧时告警行的最小间隔（毫秒）：⛔ 不每个 tick 刷屏。
const CAPTURE_STALL_WARN_REPEAT_MS: u64 = 5_000;

/// 两个时刻之间的毫秒数（饱和到 `u64::MAX`；T-FIX-538 的读数换算唯一处）。
fn elapsed_ms(now: std::time::Instant, since: std::time::Instant) -> u64 {
    u64::try_from(now.duration_since(since).as_millis()).unwrap_or(u64::MAX)
}

/// ⭐ **T-FIX-508**：输入源连续这么久只返回 0 帧，就判定设备已停止送帧。
///
/// 工作线程按 1 ms 轮询；真实设备在正常工作时应不断有块（即使内容是静音）。
/// 1 s 远大于调度抖动，又足够让用户感到“设备一断，录音自己停”。测试用更短
/// 阈值，避免每个用例等满一秒。
#[cfg(not(test))]
const INPUT_STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);
#[cfg(test)]
const INPUT_STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// 录制参数。
#[derive(Clone, Copy, Debug, PartialEq)]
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
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            seconds: 2.0,
            sample_rate: 48_000,
            channels: 2,
            // 1 秒的环：默认参数下**不应**发生丢弃（判据另用小环制造丢弃）。
            capacity_frames: 48_000,
            drain_batch: 4096,
            tone_hz: TEST_TONE_HZ,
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
    /// CLI/UI 汇总据此给条数＋原因，⛔ 不再只报一个计数。
    pub audio_clips_skipped: Vec<String>,
    /// ⭐ 捕获开始的走带 tick（T-FIX-239）：调用方在起录时给的
    /// `起录播放头 + 预备拍 tick`；`None` = 调用方没给（直接用 `Recorder` 的
    /// 旧路，或 `--record-wav` 这类不走走带的入口）⇒ 落点方按停录播放头回落
    /// （旧口径，见 `host::RecordControl`）。
    pub start_tick: Option<u64>,
    /// ⭐ **T-FIX-758**：按墙钟与采样率对照 `pulled` 得到的输入时长缺口。
    /// `0` 段 = 每个正块都跟上了设备时钟；>0 不代表 WAV 无效，但必须响亮上报。
    pub gaps: RecordGaps,
    /// ⭐ **T-FIX-759**：录音期间输入流后端错误读数（运行期累计，停录时带入报告）。
    /// `errors == 0` = 后端没报错；非零不必然截断 WAV，但必须响亮上报。
    pub backend: InputBackendHealth,

    /// ⭐ **捕获健康读数**（T-FIX-538）：墙钟、零帧累计、输入流重建次数与失败。
    pub capture: CaptureHealth,

    /// ⭐ **T-FIX-2005294：循环录制的多遍 take**（第 2 遍起，按时间顺序）。
    ///
    /// 只有一遍时为空；主报告本身就是第 1 遍。每一遍都是完整的
    /// [`RecordReport`]（自己的落盘路径／帧数／起录 tick），落点方依次落地。
    pub additional_takes: Vec<RecordReport>,
}

/// ⭐ **T-FIX-759：输入源的后端健康读数**。
///
/// 计数器来自音频后端（`InputStreamHandle::backend_errors` 及其分档），
/// 是**只增的原子量**；`next_block` 返回非零帧并不代表后端没有报过错。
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
///
/// 设备短时断流（每次 `< INPUT_STALL_TIMEOUT` 就回一帧）不会触发 T-FIX-508 的
/// `InputLost`，但录音仍会带上静默时间缺口。这里按“相邻两个正块之间墙钟应得帧数
/// vs 实际拉到的帧数”累计，和端点重建分开：⛔ 本结构不重连设备、不伪造帧。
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
///
/// 停录报告 [`RecordReport::gaps`] 只在 `stop` 后才有；录音中的 UI 需要同一套
/// 缺口读数与预备拍进度。该快照由工作线程持续发布，**只读**，⛔ 不改变录音/
/// 停录路径，⛔ 不伪造帧、⛔ 不重连设备。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordLiveStatus {
    /// 本次会话的预备拍总帧数（0 = 没有预备拍）。
    pub count_in_total_frames: u64,
    /// 预备拍还剩多少帧（正式录音开始后恒为 0）。
    pub count_in_remaining_frames: u64,
    /// 是否已经越过预备拍、进入正式录音。
    pub recording_started: bool,
    /// ⭐ **T-FIX-2005294：捕获是否已打开**（punch-in 之后才推帧）。
    /// 无门控 ⇒ 恒 `true`；有门控时 UI 据此把红灯推迟到真正开始捕获。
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
    ///
    /// 阈值以下（或尚未进入正式录音）⇒ `None`，避免无缺口/微小抖动误报。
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
    ///
    /// ⭐ T-FIX-538 起**追加**捕获健康键（`wall-ms` / `stalled-ms` / `rebuilds` /
    /// `rebuild-failures`）：既有键与键序一位不动（既有解析器不受影响）。
    /// ⭐ T-FIX-2005294 起**末尾追加** `takes=`（多遍时才出现，单遍不写）。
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
///
/// 口径（三条都要在报告里能读出来）：
///
/// - `wall_ms`：从录音工作线程起跑到停录信号被看到的总墙钟（含预备拍）；
/// - `stalled_ms`：其中**连续零帧**的累计毫秒（`next_block` 连续返回 0 的时段之和）；
/// - `rebuilds` / `rebuild_failures`：输入流的重建**尝试**次数与其中失败次数
///   （成功 = `rebuilds - rebuild_failures`）。
///
/// ⚠ 判"设备零帧"的**唯一**正确姿势是比较 `wall_ms` 与 `frames`（用
/// [`Self::expected_frames`] 换算），⛔ 不是看 `dropped`：后者只说明"环满了拒帧"，
/// 设备一帧没送来时它恒为 0。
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
    /// 流启动失败 —— 由 [`crate::record_device::InputSourceFactory::open`] 原样给出。
    ///
    /// ⚠ 与 [`Self::Invalid`] **分开**：这是"环境打不开"，那头是"调用方给错了" ——
    /// 把两者混在一起会把排查方向引错（与引擎 `DeviceError` 把输入/输出分开同一条理由）。
    /// ⛔ 本变体**绝不**表示"那就录静音"：出现它 ⇒ **没有**会话、**没有**文件。
    Source(String),
    /// ⭐ **T-FIX-508**：已经开始的录音，输入源连续 [`INPUT_STALL_TIMEOUT`] 返回 0 帧
    /// （设备被拔掉 / 音频服务重启 / 后端流失效）。出现它 ⇒ 录音已停止，且
    /// [`Recorder::stop`] **不写**一条短 WAV，而是把这条原因原样交给 UI。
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
/// 还原成交错样本 ⇒ 之后统一走量化 ＋ `write_plain_wav`（⛔ 不在这里写文件）。
#[derive(Debug, Default)]
struct SampleSink {
    pending: Vec<u8>,
    samples: Vec<f32>,
}

impl SampleSink {
    /// 把完整的 4 字节组解成样本；不足 4 字节的尾巴留到下一次（`Write` 可能分批到达）。
    fn decode(&mut self) {
        let whole = self.pending.len() - self.pending.len() % 4;
        // `as_chunks` 而不是 `chunks_exact`：clippy 要求常量块长用前者（编译期就保证长度）。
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
///
/// 包一层 `SampleSink` 的解码（4 字节组 ⇒ f32 样本，不足 4 字节的尾巴留到
/// 下一次），再把解出的样本按帧切分到各遍 take 里：
/// - 第 0 遍长 `first_span_frames` 帧，其余遍长 `span_frames` 帧；
/// - 跨越边界的一次 `write` 在边界处切开，⛔ 不丢帧、不跨遍混帧；
/// - 轮换只发生在**推入**的帧流上（预备拍／punch-in 之前的帧从不进这里，
///   故跨度按推入帧计数，与宿主换算的帧偏移同一口径）。
///
/// `span_frames == u64::MAX` ⇒ 永不轮换（单遍；调用方用 `RecordGate::default`
/// 时工作线程仍走本类型，行为与 `SampleSink` 一致）。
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

/// 一遍 take 的**磁盘 spool**：匿名的临时文件，写满就轮换，内存里不攒样本。
///
/// 引擎写进来的本来就是小端 f32 字节，这里按帧边界整段落进文件；
/// 停录时从文件头按 1 MiB 块读回量化（见 [`write_take_wav`]），
/// 因此 RSS 与 take 长度脱钩（T-FIX-2014091）。
struct TakeSpool {
    file: std::fs::File,
    frames: u64,
}

impl TakeSpool {
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            file: tempfile::tempfile()?,
            frames: 0,
        })
    }

    fn write_samples(&mut self, samples: &[f32]) -> std::io::Result<()> {
        // 小缓冲把 f32 转成小端字节，⛔ 不按样本一次 syscall。
        let mut bytes = Vec::with_capacity(samples.len().min(1024) * 4);
        for chunk in samples.chunks(1024) {
            bytes.clear();
            for sample in chunk {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            self.file.write_all(&bytes)?;
        }
        Ok(())
    }

    fn rewind(&mut self) -> std::io::Result<()> {
        use std::io::Seek as _;
        self.file.seek(std::io::SeekFrom::Start(0))?;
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
    /// 判空 ⇒ 单遍路径的行为与今日一致）。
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
        let whole = self.pending.len() - self.pending.len() % 4;
        let mut samples = Vec::with_capacity(whole / 4);
        let (chunks, _) = self.pending[..whole].as_chunks::<4>();
        for chunk in chunks {
            samples.push(f32::from_le_bytes(*chunk));
        }
        self.pending.drain(..whole);
        // 按帧切分到各遍：一次 write 可能跨越轮换边界，逐段切开。
        let width = usize::from(self.channels.max(1));
        let mut offset = 0usize;
        while offset < samples.len() {
            let span = self.current_span_frames();
            let remaining_frames = span.saturating_sub(self.current_frames);
            if remaining_frames == 0 {
                self.seal_current()?;
                continue;
            }
            let frames_here = ((samples.len() - offset) / width).min(remaining_frames as usize);
            if frames_here == 0 {
                // 不足一帧的残余样本（只在声道数与字节流不对齐时出现）⇒ 丢弃，
                // 与 `push_input_block` “末尾不足一帧的残余样本被忽略”同一口径。
                break;
            }
            let take = frames_here * width;
            self.current
                .write_samples(&samples[offset..offset + take])?;
            self.current.frames += frames_here as u64;
            self.current_frames += frames_here as u64;
            offset += take;
            if self.current_frames >= span {
                self.seal_current()?;
            }
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.current.file.flush()
    }
}

/// 录一段**测试音**并落成 WAV：建环 ⇒ 推帧 ⇒ 抽干 ⇒ 量化 ⇒ 一次落盘。
///
/// # Errors
///
/// 参数非法 / 抽干 I/O 失败 / WAV 写出被拒。⛔ 失败时**不写任何文件**（唯一落盘点在最后一步）。
pub fn record_test_tone(path: &Path, options: &RecordOptions) -> Result<RecordReport, RecordError> {
    if options.seconds <= 0.0 {
        return Err(RecordError::Invalid("录制秒数必须大于 0".to_owned()));
    }
    if options.channels == 0 || options.capacity_frames == 0 || options.drain_batch == 0 {
        return Err(RecordError::Invalid(
            "声道数 / 环容量 / 抽取批大小都必须大于 0".to_owned(),
        ));
    }
    let total_frames = (options.seconds * options.sample_rate as f32) as u64;

    // ---- ① 构造期：**唯一分配点** ----
    let (mut sender, receiver) = record_channel(options.capacity_frames, options.channels);

    // ---- ② 生产端 ＋ ③ 消费端**交错**（贴近真实双线程拓扑：录的同时后台抽干）----
    //
    // ⚠ 为什么必须交错（本机实测的教训）：若"先全推、再抽干"，一条 1 秒的环在 8 秒请求下只能
    // 留下 1 秒（实测 `frames=48000 / dropped=336000`）⇒ 用户拿到的文件比请求短得多。
    // 交错之后环只需容纳**一个批**，丢弃只在"批比环还大"或真的跟不上时才发生（正是要被观测的场景）。
    let mut drain = RecordDrain::new(receiver, SampleSink::default());
    let mut frame = vec![0.0_f32; usize::from(options.channels)];
    let mut phase = 0.0_f32;
    let step = core::f32::consts::TAU * options.tone_hz / options.sample_rate as f32;
    for index in 0..total_frames {
        // ⭐ `#234`：正弦走纯 Rust `libm::sinf`（⛔ 不是宿主 `f32::sin`）—— 测试音
        // 会被量化成 WAV 字节落盘，同一请求必须在每个平台产出同一串字节
        // （[ARCH-DET-001]；`#233` 的同一条口径）。
        let value = libm::sinf(phase) * TEST_TONE_AMPLITUDE;
        // clippy 要求用 `fill` 而不是手写循环。
        frame.fill(value);
        // ⚠ 引擎已把 `push_frame` 修成**整帧原子**（`faaa7240`）⇒ ⛔ 不再需要自己先问
        // `spare_frames()`；环满由**引擎**丢弃并计**帧**数（下面直接读 `dropped_frames()`）。
        let _ = sender.push_frame(&frame);
        phase = (phase + step) % core::f32::consts::TAU;
        // 每 `drain_batch` 帧抽干一次（与生产交替）。
        // ⚠ 用**循环下标**判断（不是总帧数 —— 常量条件会让交错永不触发：本机实测踩过）。
        if (index + 1) % u64::try_from(options.drain_batch.max(1)).unwrap_or(1) == 0 {
            while drain
                .pump(options.drain_batch)
                .map_err(|error| RecordError::Io(error.to_string()))?
                > 0
            {}
        }
    }
    let pushed = sender.pushed_frames();
    // 引擎的 `dropped_frames()` 在整帧原子化之后计的是**帧**（与 `pushed_frames` 同口径）。
    let dropped = sender.dropped_frames();

    // ---- ③ 消费端：抽干（引擎写小端 f32）----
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

    // ---- 量化 ＋ 一次落盘（⛔ 不自写 RIFF 头）----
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
        // ⭐ 测试音不走走带 ⇒ 没有起录 tick（T-FIX-239）。
        start_tick: None,
        audio_clips_skipped: Vec::new(),
        gaps: RecordGaps::default(),
        backend: InputBackendHealth::default(),
        // ⭐ 测试音不是"从设备采集"⇒ 没有捕获健康读数（T-FIX-538）。
        capture: CaptureHealth::default(),
        // ⭐ 测试音只有一遍（T-FIX-2005294）。
        additional_takes: Vec::new(),
    })
}

/// ⭐ **录音会话的默认落盘路径**（`[ARCH-REC-001]`）。
///
/// 读 `YEBAN_UI_RECORD_WAV_PATH`（本 crate 既有的录音路径环境变量族，见
/// `tests/ui_module_actions.rs`）；缺省落到**当前目录**的 `ui-record.wav`
/// （与 `host::ModulePaths` 的同一族默认值同源，⛔ 不落系统临时目录 ——
/// 那里的路径带随机分量，回执行取证困难）。
#[must_use]
pub fn default_record_path() -> PathBuf {
    std::env::var_os("YEBAN_UI_RECORD_WAV_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("ui-record.wav"))
}

/// ⭐ **一次录音会话用到的参数**（路径 ＋ 建环参数）—— 任务单 `#88` 的**可注入面**。
///
/// ## 为什么要有它（⛔ 不是包装癖）
///
/// 原来这两样是**写死在录音闭包里**的：路径读环境变量、参数取
/// [`RecordOptions::default`]。于是判据想验"录到的**不是**静音"就必须
/// **改进程环境变量**才能决定落盘位置 —— 而测量纪律第 6 条明确**禁止**判据读环境。
/// 把它提升成一个**值**（[`Self::production`] 是产品那一条），判据就能从**代码缝**
/// 注入自己的路径与参数，⛔ 不碰环境、⛔ 不往仓库根写文件。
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
///
/// 宿主在起录时用工程节拍映射把 tick 区间换算成帧（与预备拍 `count_in_frames`
/// 同一口径：`TempoMap::frames_between_ticks`，起录 tick ＋ 节拍映射，假定录制
/// 期间不 seek／不变速）；`Recorder` 只认帧，⛔ 不读节拍映射、⛔ 不读工程。
/// punch 偏移以**捕获起点**（预备拍走完）为原点，轮换跨度按**推入**帧计
/// （sink 只见推入的帧流）。
///
/// 全部字段缺省（`None`）⇒ 今日行为一位不动（无门控、单遍）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordGate {
    /// punch-in 之前不推入录音环的帧数（从捕获起点算；`None` = 无门控）。
    ///
    /// 捕获起点 = 预备拍走完（`start_tick`）；宿主按
    /// `TempoMap::frames_between_ticks(start_tick, punch_in_tick)` 换算，工作线程
    /// 在内部补上预备拍长度再与拉帧计数对照。
    ///
    /// 语义与预备拍相同——“照拉、只不推”：门控打开前的块照常从源拉取
    /// （⛔ 不停拉取，真设备回调不会积压），只不推入录音环。
    pub punch_in_frames: Option<u64>,
    /// 捕获到此帧数即自动收尾本遍 take（`None` = 不自动收尾，等用户停录）。
    ///
    /// 与 `punch_in_frames` 同一起点（捕获起点，按**拉取**帧计数）；
    /// 工作线程在该边界样本级裁剪本块（超过 punch-out 的部分不推）、收尾本遍。
    pub punch_out_frames: Option<u64>,
    /// 每遍 take 的帧长（循环跨度；`None` = 单遍，不轮换）。
    pub take_span_frames: Option<u64>,
    /// 首遍 take 的帧长（起录 tick 不在循环起点时，第一遍只到循环尾）。
    /// `None` = 与 `take_span_frames` 相同。
    pub first_take_span_frames: Option<u64>,
    /// 循环起点 tick（第 2 遍起的 `start_tick`；`None` = 不轮换时无意义）。
    pub loop_start_tick: Option<u64>,
}

impl RecordGate {
    /// ⭐ **第 `index` 遍 take 的落盘路径**（`index == 0` ⇒ 主路径原样）。
    ///
    /// 其余遍在主路径文件名后加 `-take-{index + 1}`（`ui-record.wav` ⇒
    /// `ui-record-take-2.wav`），与主路径同目录、同扩展名。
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
///
/// ⭐ **为什么是 trait**：真实现要 `cpal` 的 `default_input_device` ＋ `build_input_stream`
/// （`yeban_engine::device::open_input`，线程与生命期都属引擎层），而判据要注入
/// **脚本化假源**。⇒ 本 trait 是"源的形状"，[`crate::record_device`] 是它的两条实现
/// （真设备 / 显式静音）＋ [`crate::record_device::InputSourceFactory`] 工厂缝。
///
/// ⚠ **块语义**：`next_block(frames, out)` 填**交错**样本，填 `frames × channels` 个；
/// 返回**真的填了几个帧**（0 ⇒ 暂时没有数据，调用方下一轮再问）。⛔ 不长阻塞。
pub trait InputSource {
    /// 声道数。⭐ **它是权威**：调用方（[`Recorder`]）以它为准建环 / 切块 / 写 WAV 头 ——
    /// 设备协商到的通道数与 [`RecordOptions::channels`]（**请求值**）不同时，录下来的是
    /// **设备**那一条（如实），⛔ 不是伪造的立体声。
    ///
    /// ⚠ 它**必须**与 `next_block` 实际填的交错宽度一致（否则会错位）。
    fn channels(&self) -> u16;
    /// 取下一块交错样本。返回填进去的**帧**数。
    fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize;
    /// ⭐ **T-FIX-759 健康读数**：输入后端（设备流）的累计错误计数。
    ///
    /// 默认 `0`：内存源/工程渲染源没有后端；真设备源覆盖它。
    /// ⛔ 本读数不负责重建流，也不改变 `next_block` 的 0 帧语义。
    fn backend_health(&self) -> InputBackendHealth {
        InputBackendHealth::default()
    }
    /// ⭐ **如实文案**：落进 [`RecordReport::source`] ⇒ "这条录音是从哪来的"可读、可判。
    ///
    /// ⚠ 默认值是**诚实的中性文案**（⛔ 不是"内存正弦"——那会把判据里的假源
    /// 报成产品源）；每条产品/判据实现都应当覆盖它。
    fn label(&self) -> &'static str {
        "input-source(unlabelled)"
    }

    /// ⭐ **捕获健康读数**（T-FIX-538）：源自己知道的重建次数与失败原因。
    ///
    /// 默认实现是"没有可重建的设备流"（全 0）—— 假源、静音源、斜坡源都走它。
    /// 真设备源（`DeviceInputSource`）覆盖它，把端点看护的重建记账交出来；
    /// `wall_ms` / `stalled_ms` 由 [`Recorder`] 的工作线程按实际拉取读数**覆盖**，
    /// ⛔ 不要由源自己填（源不知道录音窗口的起止）。
    fn capture_health(&self) -> CaptureHealth {
        CaptureHealth::default()
    }
}

/// ⭐ **静音源**（⭐ 任务单 `#88` 起：产品的**显式**静音腿，⛔ 不再是默认）。
///
/// ⚠ 它**必须**活着，理由有两条（第 244 条的口径）：
/// ① 判据需要一条"控制臂"（喂静音 ⇒ 落盘必须全 0）来证明非静音判据不是"有文件就算过"；
/// ② 产品需要一条**显式**选静音的路（[`crate::record_device::RECORD_SOURCE_ENV`]）——
/// 于是"录到静音"永远是**有人明确选的**，⛔ 不是"没人喂"的偶然。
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
///
/// ⚠ 与 `record_frames` 的判据**同一口径**（同一个居中斜坡公式）⇒ 两条判据可比。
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
/// `bars × 拍号分子 × (4 ÷ 分母) × (60 ÷ bpm) × 采样率`。
///
/// 一拍的实际四分音符数 = `4 ÷ 分母`；4/4 下因子为 1，现行结果不变。
/// ⭐ 确定性 ⇒ 判据可**本地**断言它（见 `count_in_tests`）。`bpm` 非有限或非正 ⇒ 退回 120
/// （⛔ 不 panic、⛔ 不产出荒谬值）。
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
/// `bars × 拍号分子 × (4 ÷ 分母) × PPQ`。走带位置按 tick 计，帧数按采样率计；起录 tick =
/// `起录时播放头 + count_in_ticks`（见 `host::RecordControl`）。
///
/// ⭐ 与 `count_in_frames` 的**同一条**口径：预备拍期间工作线程照拉、只不推，
/// 第一帧真正被推入的时刻 = 按下录音键的 tick ＋ 预备拍 tick（⛔ 不是停录时
/// 播放头在哪）。
///
/// ⭐ **整数精确**：`4 × PPQ` 可被合法分母 {1,2,4,8,16,32} 整除，先算
/// `4 × PPQ ÷ 分母` 再乘，避免先除产生有理数/浮点误差；4/4 现行结果不变。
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
///
/// ## 形状（⭐ 为什么是"停录时才落盘"）
///
/// ① **起录**：建环（唯一分配点）⇒ 起一条**后台线程**跑 [`RecordDrain`] 把样本写进
///    一个**内存 sink** ⇒ 本类型只留 [`RecordSender`]（⛔ 它才是音频线程能碰的那一半）。
/// ② **推样本**：[`Self::push_block`] 走引擎的 [`push_input_block`]（整帧、⛔ 不阻塞、⛔ 不分配）。
/// ③ **停录**：发停止信号 ⇒ 收尸 ⇒ 用**同一个** [`SampleSink`] 量化 ⇒ **一次**落盘。
///
/// ⚠ **为什么不在录音中直接写文件**：`RecordDrain` 的 sink 是**流式**的，而落盘要走
/// "量化 ＋ `write_plain_wav`"（⛔ 不自写 RIFF 头）。在内存里接住整段再落盘，可以复用
/// [`write_plain_wav`] 这**唯一**的落盘点；代价是这一段录音在内存里（⚠ 长录音要注意）。
///
/// ⚠ **源从哪来**（任务单 `#88` 起）：本类型**自己不做设备 I/O**，它只吃
/// [`InputSource`]。产品的源由 [`crate::record_device::InputSourceFactory`] 给出
/// （默认 = 真设备输入流；`YEBAN_RECORD_SOURCE=silence` = 显式静音腿），
/// ⛔ **没有**"打不开设备就悄悄录静音"这条路径（见 [`Self::start_with_factory`]）。
#[derive(Debug, Default)]
pub struct Recorder {
    /// 当前会话（`None` ⇒ 没在录）。
    session: Option<RecorderSession>,
    /// ⭐ **从设备源拉到的帧数**（⛔ 与"推入环的帧数"不同）：⭐ 预备拍期间**照拉**，故它
    /// **大于 0** 而推入为 0 ⇒ ⭐ "照拉、只不推"这件事**可被观测**（见 `count_in_tests`）。
    last_pulled: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// ⭐ **整帧成功推入的帧数**（任务单 `#88` 修）：**两条生产路共用**同一个计数器 ——
    /// 控制侧 [`Self::push_block`] 与工作线程从**源**拉块的那条路。
    /// ⚠ 修之前它**只**数控制侧 ⇒ 设备源接上后报告行会写 `pushed=0` 而 `frames` 非 0
    /// （自相矛盾的报告，本单顺手钉住）。
    pushed_frames: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// ⭐ **因环满被丢弃的帧数**（本模块的**帧**级口径，同一条路共用）。
    ///
    /// ⚠ 修之前 `stop` 里是**写死的 0**：设备源一旦跑得比抽干快，报告就会说"没丢"。
    dropped_frames: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// ⭐ **T-FIX-508**：输入源连续 0 帧/失效的**一次性**失败槽。
    ///
    /// 工作线程发现设备不再送帧时写入；`stop()` 看到它 ⇒ 返回
    /// [`RecordError::InputLost`] 且**不落短 WAV**；UI 的 500 ms 看门狗看到它
    /// ⇒ 走同一条停录/回执路径，不再等用户手动按停止。
    input_failure: std::sync::Arc<std::sync::Mutex<Option<RecordError>>>,
    /// ⭐ **T-FIX-2005294**：工作线程在 punch-out 边界**自动收尾**本遍的标志。
    ///
    /// 与 `input_failure` 同一分工：工作线程只**置位**，停录由调用方（UI 的
    /// 500 ms 看门狗 / 判据）走正常 `stop` 路径 —— 自动收尾只是"录音已到头"，
    /// ⛔ 不是失败，落盘与落点照常。
    take_ended: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// ⭐ **T-FIX-2005294**：工作线程的返回值（多遍 sink ＋ 缺口 ＋ 后端健康 ＋ 捕获健康）。
/// 单独起别名是 clippy `type_complexity` 的要求（⛔ 不把 4 元组直接钉在字段类型上）。
type RecordWorkerOutput = (
    Vec<TakeSpool>,
    RecordGaps,
    InputBackendHealth,
    CaptureHealth,
);

#[derive(Debug)]
struct RecorderSession {
    /// 生产端（⭐ 共享：工人线程从**设备源**拉块喂它，`push_block` 也可直接推）。
    ///
    /// ⚠ `Mutex` 在这里**不违反红线 7**：本类型的推入点跑在**控制侧**（UI 线程 / 后台录音
    /// 线程），⛔ **不是**音频回调。真设备源把回调搬进来时，那条路仍只用
    /// `push_input_block`（它自己不分配、不加锁地写 `rtrb`）。
    sender: std::sync::Arc<std::sync::Mutex<yeban_engine::record::RecordSender>>,
    /// 停止信号（工作线程每轮检查）。
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 工作线程（停录时收尸）。返回多遍 sink（`TakeRotatingSink::finish`；
    /// 单遍时恰好一遍，与今日行为一致）。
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
    /// `起录播放头 + 预备拍 tick`；`None` = 调用方没给（旧路）⇒ 停录时原样
    /// 带回报告，落点方按停录播放头回落（旧口径）。
    start_tick: Option<u64>,
    /// ⭐ T-FIX-1909：本次会话的预备拍总帧数（UI 据此算剩余，⛔ 不靠猜）。
    count_in_frames: u64,
    /// ⭐ T-FIX-1909：工作线程是否已越过预备拍；UI 据此立即切换状态。
    recording_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// ⭐ **T-FIX-2005294**：工作线程是否已打开 punch 捕获（punch-in 之后）。
    /// 无门控 ⇒ 起录即 `true`；UI 据此把红灯推迟到真正开始捕获。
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
    ///
    /// UI 层 500 ms 看门狗读它；读不到（没在录 / 正常录音）⇒ `None`。
    /// 返回值是**克隆**（错误原因很小），不把锁交给调用方。
    #[must_use]
    pub fn input_failure(&self) -> Option<RecordError> {
        self.input_failure.lock().ok().and_then(|slot| slot.clone())
    }

    /// ⭐ **T-FIX-2005294：工作线程是否已在 punch-out 边界自动收尾本遍**。
    ///
    /// UI 层 500 ms 看门狗读它；`true` ⇒ 走正常停录/落盘（⛔ 不是失败）。
    /// 没在录 / 未到 punch-out ⇒ `false`。
    #[must_use]
    pub fn take_ended(&self) -> bool {
        self.take_ended.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// ⭐ **T-FIX-1909：录音中的实时状态**（预备拍剩余 ＋ 实时缺口）。
    ///
    /// `None` = 没有会话（没在录）；有会话时即使仍在预备拍也返回快照。
    /// 这是 UI 轮询的唯一 live 出口：停录报告仍以 [`RecordReport::gaps`] 为准。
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
    /// [`crate::record_device::InputSourceFactory`] 给出 —— 于是"产品用什么源"成了
    /// 一个**可注入、可判**的选择，而"打不开"是一条**响亮的失败**。
    ///
    /// ⭐ 这是裁决 §2.2 的"`Recorder` 与 `host.rs` **都**通过它拿源"里 `Recorder` 那一半：
    /// 判据用 `Recorder::start_with_factory` 就能在**不碰 UI** 的前提下验源的选择/失败语义。
    ///
    /// ⛔ **失败时**：不建会话（`is_recording() == false`）、不落盘、不产生任何文件；
    /// 原因原样装进 [`RecordError::Source`]。
    ///
    /// ⭐ `start_tick`（T-FIX-239）：调用方在起录时给的捕获起点
    /// （`起录播放头 + 预备拍 tick`）；停录时原样进 [`RecordReport::start_tick`]，
    /// 落点方按它摆放（⛔ 不再读停录播放头）。`None` = 调用方没给（旧路）。
    ///
    /// # Errors
    ///
    /// [`RecordError::Source`]（工厂拒绝），以及 [`Self::start`] 的那几条。
    pub fn start_with_factory(
        &mut self,
        path: &Path,
        options: &RecordOptions,
        factory: &dyn crate::record_device::InputSourceFactory,
        count_in_frames: u64,
        start_tick: Option<u64>,
    ) -> Result<(), RecordError> {
        // ⭐ 工厂**恰好调用一次**（判据会数它）：这一处是产品路径上唯一的 `open` 调用点。
        let source = factory.open(options).map_err(RecordError::Source)?;
        self.start(path, options, source, count_in_frames, start_tick)
    }

    /// ⭐ **起录**。已有一场会话在手 ⇒ 返回错误（⛔ 不静默覆盖）。
    ///
    /// ⭐ `start_tick`（T-FIX-239）：见 [`Self::start_with_factory`]。
    ///
    /// # Errors
    ///
    /// 参数非法，或**已经在录**。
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
    ///
    /// 与 [`Self::start_with_factory`] 同一语义，另带 `gate`（见 [`RecordGate`]）。
    /// `gate == RecordGate::default()` ⇒ 与无门控路径一位不动。
    ///
    /// # Errors
    ///
    /// 工厂拒绝（[`RecordError::Source`]），以及 [`Self::start_gated`] 的那几条。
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
    ///
    /// `gate` 缺省时与 [`Self::start`] 一位不动；门控只影响**工作线程那条推入路**
    /// （控制侧 `push_block` 没有生产调用方，见其文档，⛔ 不受门控）。
    ///
    /// # Errors
    ///
    /// 参数非法（含轮换跨度为 0），或**已经在录**。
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
        // ⭐ T-FIX-2005294：跨度为 0 的轮换没有意义 ⇒ 起录时就响亮拒绝，
        // ⛔ 不在工作线程里静默当单遍。
        if gate.take_span_frames == Some(0) || gate.first_take_span_frames == Some(0) {
            return Err(RecordError::Invalid(
                "循环 take 跨度必须大于 0 帧".to_owned(),
            ));
        }
        // ⭐ **实际声道数以源为准**（任务单 `#88`）：`RecordOptions::channels` 是**请求值**，
        // 而真设备的协商结果可能只有 1 声道（macOS 内建麦克风就是）——
        // 录音环、切块宽度、WAV 头必须**一致地**用同一个数，否则就是声道错位。
        // 用源的值 = "照设备说的录一条单声道"，⛔ 不是拒绝录音、⛔ 不是偷偷上混。
        let channels = source.channels().max(1);
        let (sender, receiver) = record_channel(options.capacity_frames, channels);
        // ⭐ T-FIX-508：新会话从**没有失败**开始（上一条 take 的 InputLost 不许漏进来）。
        if let Ok(mut slot) = self.input_failure.lock() {
            *slot = None;
        }
        // ⭐ T-FIX-2005294：新会话从**未自动收尾**开始（上一条 take 的 punch-out
        // 收尾不许漏进来）。
        self.take_ended
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let input_failure_worker = std::sync::Arc::clone(&self.input_failure);
        let sender = std::sync::Arc::new(std::sync::Mutex::new(sender));
        let sender_worker = std::sync::Arc::clone(&sender);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_worker = std::sync::Arc::clone(&stop);
        let batch = options.drain_batch.max(1);
        // ⭐ **设备输入块的大小**（帧）：一个 `drain_batch` 那么多 —— 与抽干批同量级，
        // 免得"生产远快于消费"而丢帧。⚠ 它**不是**音频回调的块长（真实现的块长由设备给）。
        let block_frames = batch;
        let mut block = vec![0.0_f32; block_frames.saturating_mul(usize::from(channels))];
        // ⭐ **预备拍计数器**：`Recorder` 与 worker 共享（⭐ 让"预备拍期间**照拉**"可被观测）。
        let pulled = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let pulled_worker = std::sync::Arc::clone(&pulled);
        self.last_pulled = std::sync::Arc::clone(&pulled);
        // ⭐ T-FIX-1909：预备拍是否走完 + 实时缺口快照。工作线程写，UI 只读；
        // 锁只在后台录音线程 / UI 轮询里出现，⛔ 不进入音频回调。
        let recording_started =
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(count_in_frames == 0));
        let recording_started_worker = std::sync::Arc::clone(&recording_started);
        // ⭐ T-FIX-2005294：捕获是否已打开（punch-in 之后才推帧）。无门控 ⇒ 起录即开。
        let capture_open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            gate.punch_in_frames.is_none(),
        ));
        let capture_open_worker = std::sync::Arc::clone(&capture_open);
        // ⭐ T-FIX-2005294：punch-out 自动收尾标志（工作线程写，UI 看门狗 / 判据读）。
        let take_ended_worker = std::sync::Arc::clone(&self.take_ended);
        let live_gaps = std::sync::Arc::new(std::sync::Mutex::new(RecordGaps::default()));
        let live_gaps_worker = std::sync::Arc::clone(&live_gaps);
        // ⭐ **两条生产路共用的帧级计数器**（推入 / 丢弃）：工作线程那一半从**源**推。
        let pushed = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let pushed_worker = std::sync::Arc::clone(&pushed);
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let dropped_worker = std::sync::Arc::clone(&dropped);
        self.pushed_frames = std::sync::Arc::clone(&pushed);
        self.dropped_frames = std::sync::Arc::clone(&dropped);
        // ⭐ **如实标签**（在源被 move 进线程**之前**取一次）：它进报告的 `source=` 字段。
        let source_label = source.label();
        let sample_rate = options.sample_rate;
        let worker = std::thread::spawn(move || {
            // ⭐ T-FIX-2005294：轮换 sink 吃推入的帧流；无轮换时跨度为 `u64::MAX`，
            // 永不轮换（只多一层分发，不改样本、不改帧数）。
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
            // ⭐ **已经开始录了没有**：预备拍走完之前为 `false`。
            let mut recording = count_in_frames == 0;
            // ⭐ T-FIX-2005294：捕获是否已打开（punch-in 之前为 `false`）。
            let mut capture_open = gate.punch_in_frames.is_none();
            // ⭐ T-FIX-2005294：门控帧偏移以**捕获起点**（预备拍走完、`start_tick`）
            // 为原点；工作线程在此补上预备拍长度，换算成拉帧坐标。
            let punch_in_frames = gate
                .punch_in_frames
                .map(|frames| frames.saturating_add(count_in_frames));
            let punch_out_frames = gate
                .punch_out_frames
                .map(|frames| frames.saturating_add(count_in_frames));
            let mut pulled_so_far: u64 = 0;
            // ⭐ T-FIX-759：周期读取输入后端健康；⛔ 只读、不重建流。
            let mut backend_health = InputBackendHealth::default();
            let mut next_backend_poll = std::time::Instant::now();
            // ⭐ **T-FIX-538 捕获一致性读数**：墙钟从工作线程起跑算起（含预备拍），
            // 零帧时段按"连续 `next_block` 返回 0"累计 —— 与 `dropped`（环满拒帧）
            // 是**两件不同的事**：设备一帧没送来时 `dropped` 恒为 0。
            let capture_started = std::time::Instant::now();
            let mut stall_since: Option<std::time::Instant> = None;
            let mut stalled_ms: u64 = 0;
            let mut warned_at_ms: u64 = 0;
            // ⭐ T-FIX-508：连续 0 帧的起点。真设备正常时即使录到静音也会**送帧**；
            // 连续 0 帧只可能是后端失效/设备断开，超过阈值就停录并留错误。
            let mut zero_since: Option<std::time::Instant> = None;
            // ⚠ 轮询而非阻塞等待：`RecordDrain` 没有"等新数据"的接口，而停止必须**及时**
            // （⛔ 不能让按钮卡住）。1 ms 的休眠只在**后台线程**上，⛔ 不碰音频线程。
            while !stop_worker.load(std::sync::atomic::Ordering::Relaxed) {
                // ⭐ T-FIX-759：每 50 ms 读一次后端计数（原子量，不分配大结构）。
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
                // ⭐ **从设备输入源拉一块**（⭐ 这就是"谁在喂它"的答案）⇒ 整帧推进环。
                // ⚠ 真设备源（`crate::record_device::DeviceInputSource`）的这一拉发生在
                // **本后台线程**上：设备回调只做无锁推入，⛔ 不在这一层分配/加锁。
                let frames = source.next_block(block_frames, &mut block);
                let now = std::time::Instant::now();
                if frames == 0 {
                    // ⭐ 零帧：开始/继续计"这一段落停帧多久了"。
                    let since = *stall_since.get_or_insert(now);
                    let stalled = stalled_ms.saturating_add(elapsed_ms(now, since));
                    // ⭐ 超过阈值 ⇒ **可见告警**（持续停帧时每 5 s 最多一行）。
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
                    // ⭐ T-FIX-508：连续 0 帧超阈值 ⇒ 响亮停录（538 的重建先给流恢复机会，
                    // 恢复不了时这条看门狗再收尾；两者是"重建"与"收尾"的分工，⛔ 不是二选一）。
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
                    // ⭐ ⭐ **照拉、只不推**：预备拍期间**照常**从源拉块（⛔ 不能停止拉取，
                    // 否则真设备的回调会积压、甚至丢帧/溢出 —— 那会把"不录预备拍"变成
                    // "录音整体出问题"），但**⛔ 不推入录音环** ⇒ **不产生任何录音内容**。
                    let block_start = pulled_so_far;
                    pulled_so_far = pulled_so_far.saturating_add(frames as u64);
                    pulled_worker.store(pulled_so_far, std::sync::atomic::Ordering::Relaxed);
                    let mut block_offset = 0usize;
                    if !recording && pulled_so_far >= count_in_frames {
                        // ⭐ **样本级裁剪**：预备拍可能在**这一块的中途**结束。只把
                        // `count_in_frames` 之后的样本推入，⛔ 不整块推入（那会让首帧
                        // 比 `start_tick` 早最多一个 block）。
                        block_offset = usize::try_from(count_in_frames.saturating_sub(block_start))
                            .unwrap_or(frames)
                            .min(frames);
                        recording = true;
                        recording_started_worker.store(true, std::sync::atomic::Ordering::Relaxed);
                        // ⛔ 预备拍不是缺口：计量基准从**开始录**的这一刻起算。
                        gap_meter = InputGapMeter::new(sample_rate);
                        if let Ok(mut live) = live_gaps_worker.lock() {
                            *live = RecordGaps::default();
                        }
                    }
                    // ⭐ T-FIX-2005294：punch-in 门控（与预备拍**独立**的第二道闸）。
                    // 照拉、只不推：门控打开前的块照常从源拉取（⛔ 不停拉取，真设备
                    // 回调不会积压），只不推入录音环 ⇒ 区间外不落录。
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
                        // ⛔ punch-in 之前的拉取不是缺口：计量基准从**捕获打开**
                        // 的这一刻起算（与预备拍翻转时同一处理）。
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
                        // ⭐ T-FIX-2005294：punch-out 边界样本级裁剪 —— 本块超过 punch-out
                        // 的部分**不推**（⛔ 不整块推入，那会让尾帧比 punch-out 晚最多一个 block）。
                        if let Some(punch_out) = punch_out_frames {
                            let pushed_start = block_start.saturating_add(block_offset as u64);
                            let remaining = punch_out.saturating_sub(pushed_start);
                            frames_to_push =
                                frames_to_push.min(usize::try_from(remaining).unwrap_or(0));
                        }
                        let skip_samples = block_offset.saturating_mul(usize::from(channels));
                        let samples = frames_to_push.saturating_mul(usize::from(channels));
                        let accepted = yeban_engine::record::push_input_block(
                            &mut sender,
                            &block[skip_samples..skip_samples + samples],
                            channels,
                        );
                        // ⭐ 帧级如实计数（⭐ 与 `push_block` 那一条路共用同一对计数器）。
                        pushed_worker
                            .fetch_add(accepted as u64, std::sync::atomic::Ordering::Relaxed);
                        dropped_worker.fetch_add(
                            frames_to_push.saturating_sub(accepted) as u64,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        // T-FIX-758：以**正块**为对照点，按墙钟应得帧 vs 实际拉帧计缺口。
                        gap_meter.observe(std::time::Instant::now(), pulled_so_far);
                        // T-FIX-1909：把实时读数发布给 UI（与停录报告同一累计器）。
                        if let Ok(mut live) = live_gaps_worker.lock() {
                            *live = gap_meter.snapshot();
                        }
                    }
                    // ⭐ T-FIX-2005294：拉取已到 punch-out ⇒ 本遍自动收尾（工作线程退出
                    // 循环；宿主看门狗见 `take_ended` 后走正常停录落盘）。⛔ 不是失败。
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
            // ⭐ T-FIX-759：停录前再读一次，保证最后一段运行期的错误也进报告。
            backend_health.merge(source.backend_health());
            // 收尾前把**还开着**的零帧段闭合（否则最后一段停帧不会进报告）。
            if let Some(since) = stall_since.take() {
                stalled_ms =
                    stalled_ms.saturating_add(elapsed_ms(std::time::Instant::now(), since));
            }
            // ⭐ 收尾：把环里剩下的**全部**抽干（⛔ 不丢最后一截）。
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
            // ⭐ **源的记账（重建次数/失败）＋ 本线程的墙钟读数**：两者合进报告。
            let mut health = source.capture_health();
            health.wall_ms = elapsed_ms(std::time::Instant::now(), capture_started);
            health.stalled_ms = stalled_ms;
            // ⭐ T-FIX-2005294：轮换 sink 收尾成多遍（单遍时恰好一遍）。
            let takes = drain.into_inner().finish().unwrap_or_default();
            (takes, final_gaps, backend_health, health)
        });
        self.session = Some(RecorderSession {
            sender,
            stop,
            worker: Some(worker),
            path: path.to_path_buf(),
            options: *options,
            channels,
            // ⭐ **如实**取自源自己（⛔ 不再是一条写死的"no-device-input"文案）。
            source_label,
            // ⭐ 起录时给的捕获起点 tick（T-FIX-239）：停录时原样带回报告。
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
    ///
    /// ⚠ 没在录 ⇒ 返回 0（⛔ 不 panic、⛔ 不新建会话）。
    ///
    /// ⭐ T-FIX-2005294：本入口**不受** [`RecordGate`] 门控 —— 它没有生产调用方
    /// （只有文档与判据用它），门控只在工作线程那条推入路（见
    /// [`Self::start_gated`]）。
    pub fn push_block(&mut self, block: &[f32]) -> usize {
        let Some(session) = self.session.as_mut() else {
            return 0;
        };
        let channels = session.channels.max(1);
        let Ok(mut sender) = session.sender.lock() else {
            return 0;
        };
        let accepted = yeban_engine::record::push_input_block(&mut sender, block, channels);
        // ⭐ 与工作线程**同一对**计数器（见 [`Recorder`] 的字段文档）。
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
    ///
    /// # Errors
    ///
    /// 没在录，或抽干 / 落盘失败。
    pub fn stop(&mut self) -> Result<RecordReport, RecordError> {
        // 同步口径：停线程 + 后台落盘 + 阻塞等结果（CLI / 测试 / 不走 UI 的入口用这条）。
        self.stop_async()?.wait()
    }

    /// ⭐ **停录并交回一个可轮询的后台落盘任务**（T-FIX-430）。
    ///
    /// 与 [`Self::stop`] 的唯一区别：量化 ＋ `write_plain_wav` ＋ `metadata` 搬到**后台线程**
    /// 执行，本函数只做「发停止信号 → 收尸拿 sink → spawn 落盘线程」这几步轻活后**立即返回**。
    ///
    /// UI 主线程（Slint 回调）必须用这条：否则停录那一刻要在调用线程把整段录音量化并写
    /// 几百 MB —— 10 分钟 48 kHz 立体声是 5,760 万次量化，UI 会明显卡死（本单要解决的问题）。
    ///
    /// # Errors
    ///
    /// 没在录，或录音工作线程 panic（这些发生在 spawn 之前，仍同步返回错误）。
    pub fn stop_async(&mut self) -> Result<RecordLanding, RecordError> {
        let mut session = self
            .session
            .take()
            .ok_or_else(|| RecordError::Invalid("没有正在进行的录音".to_owned()))?;
        // ① 先发停止信号，再收尸（⛔ 顺序反了会让工作线程永远等下去）。收尸只等录音
        //    工作线程把已拉到的块写进内存 sink，这一步很快（不是量化/写盘的重活）。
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
        // ⭐ T-FIX-508：工作线程已判定输入源失效 ⇒ **响亮失败，不落一条短 WAV**。
        // 这条检查必须在量化/写盘之前；否则 UI 会拿到“录音完成”而文件已被截断。
        if let Some(error) = self.input_failure() {
            return Err(error);
        }
        // 计数器在 spawn 前读快照（会话已 take，这两条原子值此后不再变）。
        let pushed = self
            .pushed_frames
            .load(std::sync::atomic::Ordering::Relaxed);
        let dropped = self
            .dropped_frames
            .load(std::sync::atomic::Ordering::Relaxed);
        // ② 量化 ＋ 落盘搬到后台线程：本函数立即返回句柄，调用方（UI）轮询它完成。
        let handle = std::thread::spawn(move || {
            land_sink(sinks, session, pushed, dropped, gaps, backend, capture)
        });
        Ok(RecordLanding {
            handle: Some(handle),
        })
    }
}

/// ⭐ **后台落盘任务句柄**（T-FIX-430）：[`Recorder::stop_async`] 返回它，UI 轮询 `try_take`。
///
/// 量化 ＋ `write_plain_wav` ＋ `metadata` 全在这个线程里跑，UI 主线程只做「拿到句柄 ⇒
/// 显示『正在保存录音…』⇒ 定时器轮询」。句柄被丢弃而任务未 join 时，线程仍在后台跑完
/// （detach 语义），不会打断写盘 —— 但实践上要 `try_take` 到 `Some` 才算落盘完成。
#[derive(Debug)]
pub struct RecordLanding {
    handle: Option<std::thread::JoinHandle<Result<RecordReport, RecordError>>>,
}

impl RecordLanding {
    /// 非阻塞轮询：后台落盘**已结束**则 join 取走结果返回 `Some`；还在写返回 `None`。
    ///
    /// UI 定时器每 50 ms 调一次即可：`None` ⇒ 继续显示"正在保存录音…"；`Some` ⇒ 落工程 + 刷界面。
    #[must_use]
    pub fn try_take(&mut self) -> Option<Result<RecordReport, RecordError>> {
        let handle = self.handle.as_ref()?;
        if !handle.is_finished() {
            return None;
        }
        // 已完成 ⇒ take + join 是瞬时的（⛔ 不会阻塞 UI）。
        self.handle.take().map(|handle| {
            handle
                .join()
                .unwrap_or_else(|_| Err(RecordError::Invalid("落盘线程 panic".to_owned())))
        })
    }

    /// 阻塞等到落盘结束（同步口径 [`Recorder::stop`] 用）。已被 `try_take` 取走 ⇒ 返回错误。
    ///
    /// # Errors
    ///
    /// 句柄已被取走（`try_take` 已消费结果），或落盘线程 panic。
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
///
/// ⭐ 量化与写盘都在**非 UI 线程**；`sink.samples` 的所有权 move 进来，UI 线程不再持有那段
/// `f32` 全量。落盘仍是「量化成 `Vec<i32>` ＋ 一次 `write_plain_wav`」，复用唯一落盘点。
///
/// ⭐ T-FIX-2005294：`sinks` 是轮换收尾的多遍（单遍时恰好一遍）。第 0 遍落主路径，
/// 其余遍按 [`RecordGate::take_path`] 落 `-take-{n}` 路径；空遍（0 帧）不落盘、
/// 不进报告（⛔ 不产生空 WAV）。多遍报告的 `pushed`／`dropped` 全局量仍在主报告上，
/// 各遍的 `pushed` = 该遍写出帧数（⛔ 不伪造分摊）、`dropped = 0`。
/// 从磁盘 spool 分块量化并**流式**写 WAV（⛔ 不把整段 take 读回内存）。
fn write_take_wav(
    path: &std::path::Path,
    channels: u16,
    sample_rate: u32,
    take: &mut TakeSpool,
) -> Result<(), RecordError> {
    use std::io::{BufWriter, Read as _};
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
        channels,
        sample_rate,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let result = (|| -> Result<(), RecordError> {
        let mut writer = hound::WavWriter::new(BufWriter::new(file), spec)
            .map_err(|error| RecordError::Write(error.to_string()))?;
        let mut rng = DeterministicDitherRng::new(1);
        let mut bytes = vec![0_u8; 1 << 20];
        loop {
            let read = take
                .file
                .read(&mut bytes)
                .map_err(|error| RecordError::Io(error.to_string()))?;
            if read == 0 {
                break;
            }
            let whole = read - read % 4;
            let (chunks, _) = bytes[..whole].as_chunks::<4>();
            for chunk in chunks {
                let sample = f32::from_le_bytes(*chunk);
                writer
                    .write_sample(quantize_i24(sample, &mut rng))
                    .map_err(|error| RecordError::Write(error.to_string()))?;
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
    for sink in sinks.into_iter() {
        // ⭐ 帧数与 WAV 头都用**这次会话实际的**声道数（`session.channels` = 源协商值）。
        let frames = sink.frames;
        if frames == 0 {
            // ⭐ 空遍不落盘（⛔ 不产生空 WAV）：轮换时最后一遍可能一帧没填
            // （恰好落在边界上停录），直接跳过。
            continue;
        }
        // ⭐ 落盘序号按**已落的遍**计（空遍跳过不占序号 ⇒ 首个非空遍永远是主路径）。
        let take_index = reports.len();
        let path = RecordGate::take_path(&session.path, take_index);
        // 分块读 spool → 量化 → 流式写 WAV（同一个抖动种子与同一序列）。
        let mut sink = sink;
        write_take_wav(
            &path,
            session.channels,
            session.options.sample_rate,
            &mut sink,
        )?;
        let bytes = std::fs::metadata(&path)
            .map_err(|error| RecordError::Io(error.to_string()))?
            .len();
        // ⭐ 第 0 遍的起录 tick = 宿主给的捕获起点；第 2 遍起 = 循环起点 tick
        // （宿主在 `RecordGate.loop_start_tick` 里给；没给 ⇒ 沿用捕获起点）。
        let start_tick = if take_index == 0 {
            session.start_tick
        } else {
            session.gate.loop_start_tick.or(session.start_tick)
        };
        reports.push(RecordReport {
            path,
            frames,
            // ⭐ 全局推入/丢弃量只在主报告上；各遍只报自己写出的帧数。
            pushed: if take_index == 0 { pushed } else { frames },
            dropped: if take_index == 0 { dropped } else { 0 },
            bytes,
            bits: 24,
            source: session.source_label.to_owned(),
            start_tick,
            audio_clips_skipped: Vec::new(),
            gaps,
            backend,
            // ⭐ 多遍时每遍都带同一份捕获健康读数（小结构，克隆成本可忽略）。
            capture: capture.clone(),
            additional_takes: Vec::new(),
        });
    }
    let mut reports_iter = reports.into_iter();
    let Some(mut main) = reports_iter.next() else {
        // ⭐ 一帧都没录到：与今日行为一致 —— 仍落一个空 WAV（调用方按 `frames == 0`
        // 判空，⛔ 不在这里改"空录音"的口径）。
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
        });
    };
    main.additional_takes = reports_iter.collect();
    Ok(main)
}

/// ⭐ **录一段由调用方给出的帧源**（`[ARCH-REC-001]` 的"可注入源"入口）。
///
/// ⭐ 为什么是**泛型闭包**（⛔ 不是枚举、⛔ 不是 `Box<dyn FnMut>`）：注入源有两个真实用途 ——
/// ① 判据要注入**确定性斜坡**去逐样本比对；② 将来的**真声卡输入**要按块喂进来。
/// 两者都只需要"给帧号 ⇒ 给一个归一化值"，泛型把它做在**编译期**（⛔ 不付一次分配）。
///
/// ⚠ **与 [`record_test_tone`] 是同一条管道**（建环 ⇒ 整帧推送 ＋ 交错抽干 ⇒ 自己的
/// `SampleSink` ⇒ 同一量化 ＋ 同一次落盘）⇒ ⛔ **不是**判据里另写的一条旁路。
///
/// # Errors
///
/// 与 [`record_test_tone`] 同一组（参数非法 / 抽干 I/O 失败 / WAV 写出被拒）。
pub fn record_frames<F>(
    path: &Path,
    options: &RecordOptions,
    mut frame_value: F,
) -> Result<RecordReport, RecordError>
where
    F: FnMut(u64) -> f32,
{
    if options.seconds <= 0.0 {
        return Err(RecordError::Invalid("录制秒数必须大于 0".to_owned()));
    }
    if options.channels == 0 || options.capacity_frames == 0 || options.drain_batch == 0 {
        return Err(RecordError::Invalid(
            "声道数 / 环容量 / 抽取批大小都必须大于 0".to_owned(),
        ));
    }
    let total_frames = (options.seconds * options.sample_rate as f32) as u64;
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
        // ⭐ 注入帧不走走带 ⇒ 没有起录 tick（T-FIX-239）。
        start_tick: None,
        audio_clips_skipped: Vec::new(),
        gaps: RecordGaps::default(),
        backend: InputBackendHealth::default(),
        // ⭐ 注入帧不是"从设备采集"⇒ 没有捕获健康读数（T-FIX-538）。
        capture: CaptureHealth::default(),
        // ⭐ 注入帧只有一遍（T-FIX-2005294）。
        additional_takes: Vec::new(),
    })
}

/// **录"工程的声音"**：用**同一条**渲染核心（[`crate::render_core::render_project_f32_with_assets_under`]；
/// `project_dir = None` 时与 [`crate::render_core::render_project_f32`] 逐位相同）拿交错 `f32`
/// ⇒ 建环 ⇒ `push_frame` ⇒ `RecordDrain::pump` ⇒ **同一 `DeterministicDitherRng` 种子**量化
/// ⇒ `write_plain_wav`。
///
/// ## ⚠ 红线 7 的**分侧**（必须明白）
///
/// - **渲染/解析侧（前半）**：会解析 SFZ／装载快照／分配缓冲 ⇒ **允许**，但**只准在离线/控制侧**跑。
/// - **生产端（`push_frame`）**：⛔ **不得分配／加锁／做 I/O**（引擎已保证）——若违反，实时录音线程会
///   爆音、丢帧、甚至优先级反转（这就是红线 7 的后果）。
///
/// # Errors
///
/// 渲染失败（空工程／计划编译／引擎装载）／抽干 I/O 失败／WAV 写出被拒。⛔ 失败时不写任何文件。
///
/// ⚠ 本入口**不知道工程文件在哪**（`project_dir = None` ⇒ 相对 SFZ 路径从仓库根 ⇒ cwd
/// 解析，任务单 `#164`／`#165` 的旧口径）。⭐ 生产 `--record-wav` 走
/// [`record_project_under`]：它把 `--open` 那个文件的父目录交给渲染核心，于是"样本放在
/// 工程旁边"与 `--export-wav` **同一个语义**（任务单 `#168`／`#170`）。
///
/// `project_dir = None` 是**如实的**"这次录制没有工程目录"（样本工程 / 没有 `--open`）：
/// ⛔ 不假装有一个，也⛔ 不改写模型里的路径字符串；解析失败时
/// [`crate::sfz_load::SfzPathError`] 的原文会逐条列出**试过的根**。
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
/// 路径的第一个候选根，与 [`crate::export_wav::export_wav_with_sfz_file_and_assets_under`]
/// 的 `project_dir` 是**同一条**语义 —— 目录跟着**当前工程文件**走）。
///
/// ## 这一跳为什么是**一层**、且没有改公共签名
///
/// 调用链：`cli` 的 `Loaded::project_dir()`（`--open` 的文件父目录）
/// ⇒ **本入口** ⇒ [`crate::render_core::render_project_f32_with_assets_under`]。
/// 旧入口 [`record_project`] 原样委托 `None` ⇒ 旧行为**逐位不变**（`#168` 的
/// `_under` 形状）。
///
/// `project_dir = None` ⇒ 与 [`record_project`] **逐位相同**（`SfzRoots::none()`
/// ⇒ 仓库根 ⇒ cwd）。
///
/// # Errors
///
/// 与 [`record_project`] 相同。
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
    if options.seconds <= 0.0 {
        return Err(RecordError::Invalid("录制秒数必须大于 0".to_owned()));
    }
    if options.channels == 0 || options.capacity_frames == 0 || options.drain_batch == 0 {
        return Err(RecordError::Invalid(
            "声道数 / 环容量 / 抽取批大小都必须大于 0".to_owned(),
        ));
    }
    // ---- 渲染侧（离线；允许分配）----
    let wav_options = crate::export_wav::WavExportOptions {
        container: crate::export_wav::ExportContainer::Wav,
        frames: (options.seconds * options.sample_rate as f32) as u64,
        sample_rate: options.sample_rate,
        channels: usize::from(options.channels),
        seed: 1,
        use_engine_source: true,
        // `--record-wav` 的位深**不在本切片的选择面里**：钉住 24-bit（旧行为），
        // 于是"录制"的中间渲染仍与 `--export-wav` 的缺省同一格式。
        bit_depth: yeban_render::dither::BitDepth::Int24,
        // ⭐ 任务单 `#302`：本票的 per-call 开关只开**导出侧**；录制默认关
        // （`#170` 的逐位契约不变）。
        limiter: false,
        // ⭐ 审评 2026-10-31（P1-1）：录制走缺省多线程（与 `--export-wav` 缺省同一口径）。
        threads: None,
        // 响度归一化是**导出侧**的 per-call 开关：录制不设 ⇒ `None` ⇒ 不做
        // （与上面 `--limiter` 的"只开导出侧"同款纪律）。
        loudness: None,
    };
    // ⭐ `#170`：与 `--export-wav` **同一个**渲染入口 —— 工程目录（若知道）是相对
    //    `sampler.path` 的第一个候选根。`project_dir = None` ⇒ `&[]` 资产池 ＋ 旧根，
    //    与 `render_project_f32` 的委托路径**逐位相同**。
    let rendered = crate::render_core::render_project_f32_with_assets_under(
        project,
        wav_options,
        sfz,
        &[],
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
    // ---- 构造期：唯一分配点 ----
    let (mut sender, receiver) = record_channel(options.capacity_frames, options.channels);
    // ---- 生产端（逐帧推；红线 7 安全）＋ 消费端**交错抽干** ----
    //
    // ⚠ 必须交错（与 `record_test_tone` 同一条教训）：若"先全推、再抽干"，一条 1 秒的环在 8 秒请求下
    // 只能留下 1 秒（实测 `帧 48000 / 丢弃 336000`）⇒ 录音比工程短、⛔ 更谈不上逐位一致。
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
    // ---- 消费端：把剩下的抽干 ----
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
        // ⭐ 工程渲染录音不走走带 ⇒ 没有起录 tick（T-FIX-239）。
        start_tick: None,
        audio_clips_skipped,
        gaps: RecordGaps::default(),
        backend: InputBackendHealth::default(),
        // ⭐ 工程渲染不是"从设备采集"⇒ 没有捕获健康读数（T-FIX-538）。
        capture: CaptureHealth::default(),
        // ⭐ 工程渲染只有一遍（T-FIX-2005294）。
        additional_takes: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rss_kb() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                status
                    .lines()
                    .find(|line| line.starts_with("VmRSS:"))
                    .and_then(|line| line.split_whitespace().nth(1))
                    .and_then(|value| value.parse().ok())
            })
            .unwrap_or(0)
    }

    /// T-FIX-2014091：30 分钟立体声 take 写入磁盘 spool，RSS 不随长度增长；
    /// 停录后流式写 WAV，帧数与 spool 一致。旧路径把同样的 691 MB 样本全留在内存。
    #[test]
    fn thirty_minute_take_spools_to_disk_with_bounded_rss() {
        let frames = 30 * 60 * 48_000_u64;
        let channels = 2_usize;
        let mut sink =
            TakeRotatingSink::new(u64::MAX, u64::MAX, channels as u16).expect("创建 spool");
        let rss_before = rss_kb();
        let mut peak = rss_before;
        let mut block = vec![0.0_f32; 512 * channels];
        let mut bytes = Vec::with_capacity(block.len() * 4);
        for start in (0..frames).step_by(512) {
            let count = usize::try_from((frames - start).min(512)).unwrap();
            for (index, sample) in block[..count * channels].iter_mut().enumerate() {
                *sample = ((start as usize + index / channels) % 997) as f32 / 997.0 - 0.5;
            }
            bytes.clear();
            for sample in &block[..count * channels] {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            sink.write_all(&bytes).expect("写 spool");
            if start % (48_000 * 60) == 0 {
                peak = peak.max(rss_kb());
            }
        }
        peak = peak.max(rss_kb());
        let takes = sink.finish().expect("收尾");
        assert_eq!(takes.len(), 1);
        assert_eq!(takes[0].frames, frames);
        let dir = temp_dir("long-spool");
        let path = dir.join("long.wav");
        let mut take = takes.into_iter().next().expect("一遍");
        write_take_wav(&path, channels as u16, 48_000, &mut take).expect("写 WAV");
        let reader = hound::WavReader::open(&path).expect("读 WAV");
        let spec = reader.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 48_000);
        assert_eq!(u64::from(reader.len()) / u64::from(spec.channels), frames);
        let peak_delta_mb = peak.saturating_sub(rss_before) / 1024;
        eprintln!(
            "LONG_TAKE frames={frames} samples={} old_held_mb={} peak_rss_delta_mb={peak_delta_mb} wav_bytes={}",
            frames * channels as u64,
            frames * channels as u64 * 4 / 1024 / 1024,
            std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0)
        );
        assert!(
            peak_delta_mb < 256,
            "30 分钟 take 的 RSS 增长必须 <256 MiB（模块内并行测试留有基线噪声；隔离跑实测约 4 MiB），实测 {peak_delta_mb} MiB"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-rec-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// T-FIX-508：先送几块真帧，随后永久返回 0 —— 模拟设备被拔掉/音频服务重启后的
    /// cpal 输入流（回调继续活着但环里永远没有新帧）。
    struct StallAfter {
        channels: u16,
        remaining: usize,
        produced: u64,
    }

    impl InputSource for StallAfter {
        fn channels(&self) -> u16 {
            self.channels
        }

        fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize {
            if self.remaining == 0 {
                return 0;
            }
            self.remaining -= 1;
            let channels = usize::from(self.channels.max(1));
            let fill = frames.saturating_mul(channels).min(out.len());
            for sample in &mut out[..fill] {
                self.produced = self.produced.saturating_add(1);
                *sample = (self.produced as f32 * 0.001).sin();
            }
            fill / channels
        }
    }

    /// ⭐ T-FIX-758 判据源：每隔 40 ms 只回 **1 帧**，其余轮询返回 0 帧。
    /// 每次 0 帧都短于 `INPUT_STALL_TIMEOUT`（测试口径 250 ms）⇒ 不会触发
    /// `InputLost`；但按墙钟应得帧对照，录音带着大量静默缺口。
    struct OneFrameEvery {
        channels: u16,
        next_at: std::time::Instant,
    }

    impl InputSource for OneFrameEvery {
        fn channels(&self) -> u16 {
            self.channels
        }

        fn next_block(&mut self, _frames: usize, out: &mut [f32]) -> usize {
            let now = std::time::Instant::now();
            if now < self.next_at {
                return 0;
            }
            self.next_at = now + std::time::Duration::from_millis(40);
            let channels = usize::from(self.channels.max(1));
            for sample in &mut out[..channels] {
                *sample = 0.25;
            }
            1
        }

        fn label(&self) -> &'static str {
            "criterion-one-frame-every-40ms"
        }
    }

    /// ⭐ T-FIX-759 判据源：**一直送帧**，但后端健康读数带注入的错误/端点失效。
    /// 旧的零帧看门狗永远不会触发 ⇒ 只有读取 `backend_health` 才能发现它。
    struct BackendFaultSource {
        channels: u16,
        health: InputBackendHealth,
    }

    impl InputSource for BackendFaultSource {
        fn channels(&self) -> u16 {
            self.channels
        }

        fn next_block(&mut self, _frames: usize, out: &mut [f32]) -> usize {
            let channels = usize::from(self.channels.max(1));
            out[..channels].fill(0.25);
            1
        }

        fn backend_health(&self) -> InputBackendHealth {
            self.health
        }

        fn label(&self) -> &'static str {
            "criterion-backend-fault"
        }
    }

    /// 判据：连续 0 帧达到阈值 ⇒ `InputLost`，且**不写短 WAV**；旧路径会在这里
    /// 返回 `Ok(RecordReport { frames: ... })`，把截断当成功。
    #[test]
    fn an_input_stall_is_reported_and_leaves_no_short_wav() {
        let dir = temp_dir("input-stall");
        let path = dir.join("take.wav");
        let options = RecordOptions {
            seconds: 0.2,
            capacity_frames: 48_000,
            ..RecordOptions::default()
        };
        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &options,
                Box::new(StallAfter {
                    channels: 2,
                    remaining: 8,
                    produced: 0,
                }),
                0,
                None,
            )
            .expect("起录");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while recorder.input_failure().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let failure = recorder.input_failure().expect("输入停帧必须被看门狗抓到");
        assert!(
            matches!(failure, RecordError::InputLost(_)),
            "必须是 InputLost: {failure:?}"
        );
        let error = recorder.stop().expect_err("停录必须响亮失败");
        assert!(
            matches!(error, RecordError::InputLost(_)),
            "stop 必须原样返回 InputLost: {error:?}"
        );
        assert!(
            !path.exists(),
            "⛔ 输入失效时不许留下一条短 WAV（{} 存在）",
            path.display()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ **T-FIX-758 判据**：注入间歇断流（每 40 ms 只回 1 帧，连续 0 帧从不超过
    /// `INPUT_STALL_TIMEOUT`）⇒ 旧判据不会报 InputLost，但报告必须带可读的缺口读数
    /// 并触发响亮阈值；修复前 `gaps` 全 0、按成功静默落盘。
    #[test]
    fn intermittent_dropout_reports_a_loud_gap_not_a_clean_success() {
        let dir = temp_dir("input-gaps");
        let path = dir.join("gappy.wav");
        let options = RecordOptions {
            seconds: 0.3,
            sample_rate: 48_000,
            channels: 2,
            capacity_frames: 48_000,
            ..RecordOptions::default()
        };
        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &options,
                Box::new(OneFrameEvery {
                    channels: 2,
                    next_at: std::time::Instant::now(),
                }),
                0,
                None,
            )
            .expect("起录");
        // 220 ms < 测试口径的 250 ms InputLost 阈值；但足够跨出多个 40 ms 缺口。
        std::thread::sleep(std::time::Duration::from_millis(220));
        let report = recorder.stop().expect("间歇断流不得判成 InputLost");
        assert!(
            report.frames > 0,
            "设备仍在回帧，WAV 必须有内容；缺口靠计量而非判死"
        );
        assert!(
            report.gaps.is_loud(),
            "间歇断流必须触发缺口阈值: {:?}",
            report.gaps
        );
        assert!(
            report.gaps.count >= 2,
            "至少两个 40 ms 级缺口应被计数: {:?}",
            report.gaps
        );
        assert!(
            report.gaps.expected_frames > 0 && report.gaps.missing_frames > 0,
            "墙钟应得帧与实际拉帧必须都有读数: {:?}",
            report.gaps
        );
        let summary = report.summary();
        assert!(
            summary.contains("gaps=") && summary.contains("gap-ratio="),
            "摘要必须带缺口读数（CLI/回执可见）: {summary}"
        );
        // ⛔ 不把缺口伪装成零：累计占比必须明显 >1%。
        assert!(
            report.gaps.ratio_percent() > 1.0,
            "累计缺口必须 >1%: {:.3}%",
            report.gaps.ratio_percent()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ T-FIX-758 边界：阈值判定只看单次 >100 ms 或累计 >1%；
    /// 1 ms 的轻微抖动不得借累计阈值放大成响亮失败。
    #[test]
    fn gap_loudness_thresholds_are_exactly_single_100ms_or_cumulative_one_percent() {
        let quiet = RecordGaps {
            count: 2,
            total_ms: 10,
            max_ms: 10,
            missing_frames: 480,
            expected_frames: 48_000,
        };
        assert!(!quiet.is_loud(), "累计 1% 且单次 10ms ⇒ 不响亮: {quiet:?}");
        let single = RecordGaps {
            max_ms: 101,
            ..quiet
        };
        assert!(single.is_loud(), "单次 101ms 必须响亮: {single:?}");
        let cumulative = RecordGaps {
            missing_frames: 481,
            ..quiet
        };
        assert!(
            cumulative.is_loud(),
            "累计 481/48000 > 1% 必须响亮: {cumulative:?}"
        );
        let exactly_one_percent = RecordGaps {
            missing_frames: 480,
            ..quiet
        };
        assert!(!exactly_one_percent.is_loud(), "恰好 1% 按“>1%”口径不响亮");
    }

    /// ⭐ **T-FIX-1909 判据**：live 快照的预备拍剩余随拉帧单调递减，
    /// 正式录音开始后立即不可见；缺口只有跨过既有 `is_loud` 阈值才预警。
    #[test]
    fn live_status_clears_count_in_and_warns_only_when_gap_is_loud() {
        let before = RecordLiveStatus {
            count_in_total_frames: 96_000,
            count_in_remaining_frames: 96_000,
            recording_started: false,
            // ⭐ 本判据不涉 punch 门控 ⇒ 捕获恒开（T-FIX-2005294）。
            capture_open: true,
            gaps: RecordGaps::default(),
        };
        assert!(before.count_in_visible(), "预备拍期间必须显示剩余");
        assert!(
            before.gap_warning().is_none(),
            "预备拍期间 / 无缺口不得预警"
        );
        assert_eq!(before.count_in_remaining_seconds(48_000), 2.0);

        let middle = RecordLiveStatus {
            count_in_remaining_frames: 48_000,
            ..before
        };
        assert!(middle.count_in_visible(), "预备拍未走完仍须显示");
        assert!(
            middle.count_in_remaining_frames <= before.count_in_remaining_frames,
            "剩余帧必须单调递减"
        );
        assert_eq!(middle.count_in_remaining_seconds(48_000), 1.0);

        let after = RecordLiveStatus {
            count_in_remaining_frames: 0,
            recording_started: true,
            ..before
        };
        assert!(!after.count_in_visible(), "正式录音开始后必须清除预备拍");
        assert_eq!(after.count_in_remaining_seconds(48_000), 0.0);

        let quiet = RecordLiveStatus {
            recording_started: true,
            gaps: RecordGaps {
                count: 2,
                total_ms: 10,
                max_ms: 10,
                missing_frames: 480,
                expected_frames: 48_000,
            },
            ..after
        };
        assert!(
            quiet.gap_warning().is_none(),
            "正好 1% / 单次 10ms 不得触发预警"
        );

        let loud = RecordLiveStatus {
            gaps: RecordGaps {
                max_ms: 101,
                ..quiet.gaps
            },
            ..quiet
        };
        assert_eq!(
            loud.gap_warning().map(|gaps| gaps.max_ms),
            Some(101),
            "单次 >100ms 必须在录音中给出预警快照"
        );
        let cumulative = RecordLiveStatus {
            gaps: RecordGaps {
                missing_frames: 481,
                ..quiet.gaps
            },
            ..quiet
        };
        assert!(
            cumulative.gap_warning().is_some(),
            "累计 >1% 必须在录音中给出预警快照"
        );
    }

    /// ⭐ **T-FIX-1909 判据（集成）**：停录前就能从 `Recorder::live_status()`
    /// 读到响亮缺口；停录后的 `RecordReport.gaps` 仍保留同一份读数，WAV 仍落盘。
    #[test]
    fn live_gap_status_is_visible_before_stop_and_report_is_preserved() {
        let dir = temp_dir("live-gaps");
        let path = dir.join("gappy.wav");
        let options = RecordOptions {
            seconds: 0.3,
            sample_rate: 48_000,
            channels: 2,
            capacity_frames: 48_000,
            ..RecordOptions::default()
        };
        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &options,
                Box::new(OneFrameEvery {
                    channels: 2,
                    next_at: std::time::Instant::now(),
                }),
                0,
                None,
            )
            .expect("起录");

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        let mut live = None;
        while std::time::Instant::now() < deadline {
            live = recorder.live_status();
            if live
                .as_ref()
                .is_some_and(|status| status.gap_warning().is_some())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let live = live.expect("录音中必须有 live 快照");
        assert!(live.recording_started, "无预备拍时一开始就是正式录音");
        assert_eq!(live.count_in_remaining_frames, 0);
        assert!(!live.count_in_visible(), "正式录音不得显示预备拍");
        assert!(live.gaps.is_loud(), "停录前必须已经跨过响亮阈值");
        assert!(live.gap_warning().is_some(), "停录前必须能读出预警");
        assert!(live.gaps.count > 0 && live.gaps.expected_frames > 0);

        let report = recorder.stop().expect("间歇断流不得判成 InputLost");
        assert!(report.frames > 0, "设备仍在回帧，WAV 必须有内容");
        assert!(report.gaps.is_loud(), "停录报告必须保留同一缺口读数");
        assert!(path.exists(), "缺口不得阻止 WAV 落盘");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ **T-FIX-1909 判据（集成）**：预备拍期间 live 快照给出剩余帧，
    /// 随拉取推进单调减少；⛔ 不推入任何录音帧。
    #[test]
    fn live_status_publishes_a_monotonic_count_in_remaining() {
        let dir = temp_dir("live-count-in");
        let path = dir.join("take.wav");
        let options = RecordOptions {
            seconds: 0.05,
            sample_rate: 48_000,
            channels: 2,
            capacity_frames: 480_000,
            drain_batch: 256,
            ..RecordOptions::default()
        };
        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &options,
                Box::new(RampSource {
                    channels: 2,
                    step: 0.0001,
                    produced: 0,
                }),
                48_000 * 600,
                None,
            )
            .expect("起录");
        let first = recorder.live_status().expect("预备拍中也要有 live 快照");
        assert!(!first.recording_started, "预备拍尚未走完");
        assert!(first.count_in_visible(), "预备拍必须可显示");
        assert_eq!(first.count_in_total_frames, 48_000 * 600);
        assert!(first.count_in_remaining_frames > 0);

        std::thread::sleep(std::time::Duration::from_millis(80));
        let later = recorder.live_status().expect("预备拍中仍要有 live 快照");
        assert!(!later.recording_started);
        assert!(
            later.count_in_remaining_frames <= first.count_in_remaining_frames,
            "预备拍剩余必须单调递减: {} -> {}",
            first.count_in_remaining_frames,
            later.count_in_remaining_frames
        );
        assert!(
            later.count_in_remaining_frames > 0,
            "10 分钟预备拍不会在 80ms 内走完"
        );
        let report = recorder.stop().expect("停录");
        assert_eq!(report.pushed, 0, "预备拍期间不得推入录音帧");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ **T-FIX-759 判据 A**：源持续送帧、只有 `backend_health` 报错 ⇒ 停录报告必须
    /// 带非零错误计数、摘要可读、UI 警告存在；修复前计数恒 0、按成功静默落盘。
    #[test]
    fn backend_errors_enter_the_report_and_the_ui_warning() {
        let dir = temp_dir("backend-errors");
        let path = dir.join("faulty.wav");
        let options = RecordOptions {
            seconds: 0.3,
            capacity_frames: 48_000,
            ..RecordOptions::default()
        };
        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &options,
                Box::new(BackendFaultSource {
                    channels: 2,
                    health: InputBackendHealth {
                        errors: 3,
                        endpoint_losses: 0,
                        first_kind: Some(12),
                    },
                }),
                0,
                None,
            )
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(120));
        let report = recorder.stop().expect("非端点类后端错误不判成停录失败");
        assert!(report.frames > 0, "源持续送帧 ⇒ WAV 必须有内容");
        assert_eq!(report.backend.errors, 3, "后端错误计数必须进报告");
        assert_eq!(report.backend.endpoint_losses, 0);
        assert_eq!(report.backend.first_kind, Some(12));
        let summary = report.summary();
        assert!(
            summary.contains("input-backend-errors=3"),
            "摘要必须带后端错误读数: {summary}"
        );
        let warning = report
            .backend
            .ui_warning(&report.path)
            .expect("后端非零错误必须有 UI 警告");
        assert!(
            warning.contains("输入后端报告")
                && warning.contains(&report.path.display().to_string()),
            "UI 警告必须响亮且带保留路径: {warning}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ **T-FIX-759 判据 B**：端点失效类后端错误必须**早于**零帧看门狗停录。
    /// 源一直送非零帧 ⇒ 旧路径永远不会 `InputLost`，只有健康读数能触发。
    #[test]
    fn endpoint_loss_backend_error_stops_recording_early() {
        let dir = temp_dir("backend-endpoint-loss");
        let path = dir.join("lost.wav");
        let options = RecordOptions {
            seconds: 0.3,
            capacity_frames: 48_000,
            ..RecordOptions::default()
        };
        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &options,
                Box::new(BackendFaultSource {
                    channels: 2,
                    health: InputBackendHealth {
                        errors: 1,
                        endpoint_losses: 1,
                        first_kind: Some(3),
                    },
                }),
                0,
                None,
            )
            .expect("起录");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while recorder.input_failure().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let failure = recorder
            .input_failure()
            .expect("端点失效必须从健康读数抓到（源一直在送帧）");
        assert!(
            matches!(failure, RecordError::InputLost(_)),
            "端点失效必须走 InputLost: {failure:?}"
        );
        assert!(
            failure.to_string().contains("端点失效"),
            "错误文案必须点名端点失效: {failure}"
        );
        let error = recorder.stop().expect_err("端点失效必须响亮停录");
        assert!(
            matches!(error, RecordError::InputLost(_)),
            "stop 必须原样返回 InputLost: {error:?}"
        );
        assert!(
            !path.exists(),
            "⛔ 端点失效时不落短 WAV（{} 存在）",
            path.display()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ **T-FIX-759 判据 C**：零后端错误行为不变（正常静音测试源仍是成功、无警告）。
    #[test]
    fn zero_backend_errors_keep_the_clean_success_path() {
        let dir = temp_dir("backend-clean");
        let path = dir.join("clean.wav");
        let options = RecordOptions {
            seconds: 0.2,
            capacity_frames: 48_000,
            ..RecordOptions::default()
        };
        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &options,
                Box::new(SilenceSource { channels: 2 }),
                0,
                None,
            )
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(80));
        let report = recorder.stop().expect("零错误必须成功");
        assert_eq!(report.backend, InputBackendHealth::default());
        assert!(report.backend.ui_warning(&report.path).is_none());
        assert!(report.summary().contains("input-backend-errors=0"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 a：录出的 WAV **可被 `read_plain_wav` 读回**，帧数与推入数一致（无丢弃），样本非静音。
    #[test]
    fn the_recorded_wav_reads_back_with_the_pushed_frame_count() {
        let dir = temp_dir("readback");
        let path = dir.join("take.wav");
        let options = RecordOptions {
            seconds: 0.25,
            capacity_frames: 48_000,
            ..RecordOptions::default()
        };
        let report = record_test_tone(&path, &options).expect("录制必须成功");
        println!(
            "[record] 写出 {} 帧 / 丢弃 {} / 推入 {}；文件 {} 字节",
            report.frames, report.dropped, report.pushed, report.bytes
        );
        assert_eq!(report.dropped, 0, "默认容量 1 秒 ⇒ 0.25 秒的录制不该丢弃");
        assert_eq!(
            report.frames, report.pushed,
            "整帧契约：写出帧 == 成功推入帧（0.25 秒 @48kHz = 12000）"
        );
        assert_eq!(report.frames, 12_000, "帧数 = 秒数 × 采样率");
        let (format, buffer) = yeban_render::wav::read_plain_wav(&path).expect("可回读");
        assert_eq!(format.sample_rate, 48_000);
        assert_eq!(format.channels, 2);
        assert_eq!(format.bits_per_sample, 24);
        let frames = u64::try_from(buffer.len() / usize::from(format.channels)).expect("帧数");
        assert_eq!(frames, report.frames, "回读帧数必须等于报告帧数");
        let peak = match &buffer {
            PcmBuffer::Int24(samples) => samples
                .iter()
                .map(|sample| sample.unsigned_abs())
                .max()
                .unwrap_or(0),
            other => panic!("24-bit 整数: {other:?}"),
        };
        assert!(peak > 0, "录出的样本不许是静音（peak = {peak}）");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 b：**环满场景** ⇒ 丢弃被计数、⛔ 不 panic、半帧不入环（帧对齐），落盘文件仍合法。
    #[test]
    fn a_full_ring_drops_frames_without_panicking_and_still_writes_a_valid_wav() {
        let dir = temp_dir("fullloop");
        let path = dir.join("overflow.wav");
        let options = RecordOptions {
            seconds: 0.5,
            // 故意很小的环：160 帧（≈3.3 ms @48 kHz）⇒ 必然丢弃。
            capacity_frames: 160,
            ..RecordOptions::default()
        };
        let report = record_test_tone(&path, &options).expect("环满不是错误");
        println!(
            "[record] 小环：推入 {} / 写出 {} / 丢弃 {}（尝试 24000）",
            report.pushed, report.frames, report.dropped
        );
        assert!(
            report.dropped > 0,
            "小环必须观察到丢弃（实际 {}）",
            report.dropped
        );
        assert_eq!(
            report.frames, report.pushed,
            "整帧契约：写出帧 == 成功推入帧（半帧不入环 ⇒ 声道对齐）"
        );
        assert_eq!(
            report.pushed + report.dropped,
            24_000,
            "框架不变量：成功推入 ＋ 丢弃 == 尝试次数（0.5 秒 @48kHz）"
        );
        let (format, buffer) = yeban_render::wav::read_plain_wav(&path).expect("仍然可回读");
        let frames = u64::try_from(buffer.len() / usize::from(format.channels)).expect("帧数");
        assert_eq!(frames, report.frames, "回读帧数 == 写出帧数");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 c：**目标不可写** ⇒ 失败而⛔ 不留半成品（唯一落盘点在最后一步）。
    #[test]
    fn an_unwritable_target_fails_and_leaves_nothing_behind() {
        let dir = temp_dir("unwritable");
        // 目标是一个**目录**路径 ⇒ `write_plain_wav` 必然拒绝。
        let target = dir.join("a-directory.wav");
        std::fs::create_dir_all(&target).expect("建目录");
        let error = record_test_tone(&target, &RecordOptions::default())
            .expect_err("目录不可作为 WAV 目标");
        assert!(
            matches!(error, RecordError::Write(_)),
            "必须是写出被拒: {error:?}"
        );
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .expect("列目录")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            entries,
            vec!["a-directory.wav".to_owned()],
            "⛔ 不许留下半成品"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 a：**同一工程、同一 8 秒 ⇒ 录音与 `--export-wav` 导出**逐位一致****（判定量＝字节全等），
    /// 并配**反向对照**（两侧都非静音，⛔ 排除"都全零也算相等"）。
    #[test]
    fn recording_the_project_is_bit_identical_to_exporting_it() {
        let dir = temp_dir("project-bitexact");
        let project = yeban_model::samples::filled_project();
        let exported = dir.join("exported.wav");
        let recorded = dir.join("recorded.wav");
        let export_report = crate::export_wav::export_wav_with_sfz_file(
            &project,
            &exported,
            crate::export_wav::WavExportOptions::default(),
            None,
        )
        .expect("导出必须成功");
        let options = RecordOptions {
            seconds: 8.0,
            ..RecordOptions::default()
        };
        let record_report =
            record_project(&project, &recorded, &options, None).expect("录制必须成功");
        println!(
            "[record-project] 导出 source={} / 字节 {}；录制 source={} / 帧 {} / 丢弃 {} / 字节 {}",
            export_report.source,
            export_report.bytes,
            record_report.source,
            record_report.frames,
            record_report.dropped,
            record_report.bytes
        );
        assert_eq!(
            record_report.dropped, 0,
            "默认 1 秒环 ＋ 交错抽干 ⇒ 不该丢弃"
        );
        assert_eq!(record_report.frames, 384_000, "8 秒 @48kHz = 384000 帧");
        for path in [&exported, &recorded] {
            let (format, buffer) = yeban_render::wav::read_plain_wav(path).expect("可回读");
            assert_eq!(format.channels, 2);
            let nonzero = match &buffer {
                PcmBuffer::Int24(samples) => samples.iter().filter(|sample| **sample != 0).count(),
                other => panic!("24-bit 整数: {other:?}"),
            };
            assert!(
                nonzero > 0,
                "{} 必须非静音（非零样本 {nonzero}）",
                path.display()
            );
        }
        assert_eq!(
            std::fs::read(&exported).expect("读导出"),
            std::fs::read(&recorded).expect("读录音"),
            "同一工程同一 8 秒 ⇒ 录音与导出必须逐位一致"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 b：录工程时**环满** ⇒ 丢弃被计数（帧级）、⛔ 不 panic、文件仍合法可回读。
    #[test]
    fn recording_the_project_with_a_full_ring_counts_drops_and_still_writes_a_valid_wav() {
        let dir = temp_dir("project-overflow");
        let project = yeban_model::samples::filled_project();
        let path = dir.join("overflow.wav");
        let options = RecordOptions {
            seconds: 2.0,
            capacity_frames: 160,
            drain_batch: 4096,
            ..RecordOptions::default()
        };
        let report = record_project(&project, &path, &options, None).expect("环满不是错误");
        println!(
            "[record-project] 小环：推入 {} / 写出 {} / 丢弃 {}",
            report.pushed, report.frames, report.dropped
        );
        assert!(
            report.dropped > 0,
            "小环必须观察到丢弃（实际 {}）",
            report.dropped
        );
        assert_eq!(
            report.frames, report.pushed,
            "整帧契约：写出帧 == 成功推入帧"
        );
        assert_eq!(
            report.pushed + report.dropped,
            96_000,
            "框架不变量：成功推入 ＋ 丢弃 == 尝试次数（2 秒 @48kHz）"
        );
        let (format, buffer) = yeban_render::wav::read_plain_wav(&path).expect("仍然可回读");
        let frames = u64::try_from(buffer.len() / usize::from(format.channels)).expect("帧数");
        assert_eq!(frames, report.frames, "回读帧数 == 写出帧数");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 c：**空工程（没有轨道）** ⇒ 报错而⛔ 不 panic ＋ **不留半成品目标文件**。
    #[test]
    fn recording_an_empty_project_fails_without_leaving_a_target() {
        let dir = temp_dir("project-empty");
        let mut project = yeban_model::samples::filled_project();
        project.tracks.clear();
        let target = dir.join("never.wav");
        let error = record_project(&project, &target, &RecordOptions::default(), None)
            .expect_err("空工程必须失败");
        assert!(
            matches!(error, RecordError::Render(_)),
            "必须是渲染失败: {error:?}"
        );
        assert!(!target.exists(), "失败 ⇒ 目标文件不许存在");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 造一份"按工程音高逐键写区域"的 SFZ（＋可选 `sample=`），返回 `(instrument, sfz 路径)`。
    fn sfz_for(
        project: &yeban_model::YebanProjectV1,
        dir: &Path,
        sample: Option<&str>,
    ) -> (
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        PathBuf,
    ) {
        let mut pitches: Vec<u8> = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .flat_map(|notes| notes.values().map(|note| note.pitch))
            .collect();
        pitches.sort_unstable();
        pitches.dedup();
        let text: String = pitches
            .iter()
            .map(|pitch| match sample {
                Some(sample) => format!("<region> sample={sample} key={pitch}\n"),
                None => format!("<region> sample=a.wav key={pitch}\n"),
            })
            .collect();
        let path = dir.join("keys.sfz");
        std::fs::write(&path, &text).expect("写 SFZ");
        let instrument = yeban_engine::sfz_instrument::SfzInstrument::load(
            text,
            &yeban_sfz::parser::ParseLimits::default(),
        )
        .expect("装载");
        (std::sync::Arc::new(instrument), path)
    }

    /// 判据 a：**带 SFZ 与不带 SFZ 录同一工程 ⇒ 可区分**（判定量＝**逐字节不同**），
    /// 且**两侧都非静音**（反向对照，⛔ 排除"都全零也算相等"）。
    #[test]
    fn recording_with_an_sfz_differs_from_recording_without_one() {
        let dir = temp_dir("record-sfz-differs");
        let project = yeban_model::samples::filled_project();
        let (instrument, sfz_path) = sfz_for(&project, &dir, None);
        let with_sfz = dir.join("with-sfz.wav");
        let without = dir.join("without.wav");
        let options = RecordOptions {
            seconds: 2.0,
            ..RecordOptions::default()
        };
        let a = record_project(
            &project,
            &with_sfz,
            &options,
            Some((instrument, Some(sfz_path))),
        )
        .expect("带 SFZ 录制");
        let b = record_project(&project, &without, &options, None).expect("不带 SFZ 录制");
        println!(
            "[record-sfz] 带 SFZ source={} / 字节 {}；不带 source={} / 字节 {}",
            a.source, a.bytes, b.source, b.bytes
        );
        assert!(
            a.source.contains("sfz"),
            "来源必须明说走了 SFZ: {}",
            a.source
        );
        assert!(
            b.source.contains("引擎乐器"),
            "不带 SFZ 时来源是引擎乐器: {}",
            b.source
        );
        for path in [&with_sfz, &without] {
            let (format, buffer) = yeban_render::wav::read_plain_wav(path).expect("可回读");
            assert_eq!(format.channels, 2);
            let nonzero = match &buffer {
                PcmBuffer::Int24(samples) => samples.iter().filter(|sample| **sample != 0).count(),
                other => panic!("24-bit 整数: {other:?}"),
            };
            assert!(
                nonzero > 0,
                "{} 必须非静音（非零样本 {nonzero}）",
                path.display()
            );
        }
        assert_ne!(
            std::fs::read(&with_sfz).expect("读带 SFZ"),
            std::fs::read(&without).expect("读不带 SFZ"),
            "判定量：带 SFZ 与不带 SFZ 录出的 WAV 必须逐字节不同"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 判据 b：**带同一 SFZ ⇒ 录制与导出逐位一致**（两条路共享 `render_core` ⇒ 应当成立）。
    #[test]
    fn recording_with_an_sfz_is_bit_identical_to_exporting_with_the_same_sfz() {
        let dir = temp_dir("record-sfz-bitexact");
        let project = yeban_model::samples::filled_project();
        // 用一条**常量样本文件**，让"真的走了 SFZ 区域"也可从来源文案看出来。
        let scale = yeban_render::dither::BitDepth::Int24.full_scale_max() / 4;
        let sample_path = dir.join("const.wav");
        yeban_render::wav::write_plain_wav(
            &sample_path,
            &yeban_render::rf64::PcmFormat::integer(1, 48_000, 24),
            &PcmBuffer::Int24(vec![scale; 4_800]),
        )
        .expect("写样本");
        let (instrument, sfz_path) = sfz_for(&project, &dir, Some("const.wav"));
        let exported = dir.join("exported.wav");
        let recorded = dir.join("recorded.wav");
        let export_report = crate::export_wav::export_wav_with_sfz_file(
            &project,
            &exported,
            crate::export_wav::WavExportOptions::default(),
            Some((instrument.clone(), Some(sfz_path.clone()))),
        )
        .expect("带 SFZ 导出");
        let record_report = record_project(
            &project,
            &recorded,
            &RecordOptions {
                seconds: 8.0,
                ..RecordOptions::default()
            },
            Some((instrument, Some(sfz_path))),
        )
        .expect("带 SFZ 录制");
        println!(
            "[record-sfz] 导出 source={} / 字节 {}；录制 source={} / 帧 {} / 丢弃 {} / 字节 {}",
            export_report.source,
            export_report.bytes,
            record_report.source,
            record_report.frames,
            record_report.dropped,
            record_report.bytes
        );
        assert_eq!(record_report.frames, 384_000);
        assert_eq!(record_report.dropped, 0);
        assert_eq!(
            std::fs::read(&exported).expect("读导出"),
            std::fs::read(&recorded).expect("读录制"),
            "判定量：带同一 SFZ ⇒ 录制与导出必须逐位一致"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ **T-FIX-430 判据 ①（确定性状态机）**：`RecordLanding::try_take` 的轮询契约——
    /// 后台任务**未完成**时返回 `None`，完成后返回 `Some`，且结果**只被取走一次**。
    ///
    /// 用手工构造的**慢速**后台任务（sleep 120ms 后再给报告）驱动，⛔ 不依赖真实录音的
    /// 墙钟样本量（那样量化太快会让"耗时对比"变脆）。这条判据确定性强：慢任务完成前
    /// 轮询必为 `None`，完成后必为 `Some`、再轮询必为 `None`。
    ///
    /// ⚠ 反向腿不在这条判据里（它测的是状态机，不是"工作在哪条线程"）；"量化/写盘已
    /// 搬出调用线程"由 `stop_async_lands_the_same_bytes_as_sync_stop`（结果一致）＋
    /// 交付回执里的反向腿实证（把 `land_sink` 放回同步路径则见 `stop_async` 不再快速返回）共同保证。
    #[test]
    fn record_landing_poll_semantics_none_then_some_once() {
        let dir = temp_dir("landing-poll");
        let path = dir.join("slow.wav");
        // 手工构造一个"慢后台任务"：sleep 后返回一个最小合法报告。
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            std::fs::write(&path, b"RIFF").expect("造个文件");
            Ok(RecordReport {
                path,
                frames: 1,
                pushed: 1,
                dropped: 0,
                bytes: 4,
                bits: 24,
                source: "test-slow-landing".to_owned(),
                start_tick: None,
                audio_clips_skipped: Vec::new(),
                gaps: RecordGaps::default(),
                backend: InputBackendHealth::default(),
                capture: CaptureHealth::default(),
                additional_takes: Vec::new(),
            })
        });
        let mut landing = RecordLanding {
            handle: Some(handle),
        };
        // 慢任务还没完成 ⇒ 首次轮询必为 None（120ms 内几乎不可能完成）。
        assert!(
            landing.try_take().is_none(),
            "后台任务未完成时 try_take 必须返回 None"
        );
        // 轮询到完成。
        let report = loop {
            if let Some(result) = landing.try_take() {
                break result.expect("慢任务成功");
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        };
        assert_eq!(report.frames, 1);
        // 取走后再轮询 ⇒ None（一次性契约）。
        assert!(
            landing.try_take().is_none(),
            "结果取走后 try_take 必须返回 None（⛔ 不重复消费）"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ **T-FIX-430 判据 ②（正确性）**：`stop_async` 的后台落盘产物**可回读**，且
    /// 回读帧数 ＝ 报告帧数 ＝ 推入帧数（与同步 `stop` 同一条读回契约，⛔ 不靠"两条
    /// 实时录音逐位比对"——墙钟样本量不同会假红）。
    #[test]
    fn stop_async_lands_a_readable_wav_with_consistent_frame_count() {
        let dir = temp_dir("async-readable");
        let path = dir.join("async.wav");
        let options = RecordOptions {
            seconds: 1.0,
            capacity_frames: 480_000,
            ..RecordOptions::default()
        };

        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &options,
                Box::new(SilenceSource {
                    channels: options.channels,
                }),
                0,
                None,
            )
            .expect("异步起录");
        std::thread::sleep(std::time::Duration::from_millis(200));
        let mut landing = recorder.stop_async().expect("stop_async");
        let report = loop {
            if let Some(result) = landing.try_take() {
                break result.expect("后台落盘成功");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(report.frames > 0, "异步落盘必须真的写出帧");
        assert_eq!(
            report.frames, report.pushed,
            "整帧契约：写出帧 == 成功推入帧（异步落盘不改计数）"
        );
        // 回读：帧数、格式、字节数都要自洽。
        let (format, buffer) =
            yeban_render::wav::read_plain_wav(&path).expect("异步 WAV 必须可回读");
        assert_eq!(format.sample_rate, 48_000);
        assert_eq!(format.channels, 2);
        assert_eq!(format.bits_per_sample, 24);
        let frames = u64::try_from(buffer.len() / usize::from(format.channels)).expect("帧数");
        assert_eq!(frames, report.frames, "回读帧数必须等于报告帧数");
        assert_eq!(
            std::fs::metadata(&path).expect("metadata").len(),
            report.bytes,
            "报告字节数必须等于文件实际大小（后台读 metadata 的诚实性）"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ⭐ **T-FIX-430 判据 ③（错误腿）**：`stop_async` 在**没在录**时同步返回错误
    /// （此时根本不会 spawn 落盘线程，`RecordLanding` 不会产生）。
    #[test]
    fn stop_async_without_a_session_returns_an_error_not_a_landing() {
        let mut recorder = Recorder::new();
        assert!(
            recorder.stop_async().is_err(),
            "没在录时 stop_async 必须返回错误，⛔ 不产生空落盘任务"
        );
    }
}

#[cfg(test)]
mod injected_source_tests {
    use super::*;

    /// i24 满标（读回是归一化 [-1, 1]，i24 值除以此数）。
    const FULL_SCALE: f32 = 8_388_608.0;
    /// ⚠ 容差 = **2 个 i24 LSB**：管道**故意**带 TPDF 抖动（每样本 ±1 LSB）⇒ 不引入抖动就
    /// 不可能逐样本比对；2 LSB 是"抖动不可能超过"的上界，⛔ 不是放松到看不出错。
    const TOLERANCE_LSB: f32 = 2.0;

    /// ⭐ 判据用目录（`target/` 已 gitignore ⇒ ⛔ 不往系统目录写）。
    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/mod-app-record-injected");
        std::fs::create_dir_all(&dir).expect("建判据目录");
        dir.join(format!("{name}-{}.wav", std::process::id()))
    }

    fn options() -> RecordOptions {
        RecordOptions {
            seconds: 0.02,
            sample_rate: 48_000,
            channels: 2,
            capacity_frames: 4096,
            drain_batch: 512,
            tone_hz: TEST_TONE_HZ,
        }
    }

    /// ⭐ **判据 ①**：注入**确定性斜坡** ⇒ 落盘后**每一个**读回样本都等于**独立算出的预期值**
    /// （± 抖动上限），且**相邻帧的差**就是斜坡的步长（± 抖动上限）。
    ///
    /// ⚠ 读回是**单声道**：`read_plain_wav_mono_f32` 按 `step_by(channels)` 取**第 0 声道**
    /// （`crates/yeban-render/src/wav.rs` 的文档口径）⇒ 一个读回样本 = 一个**帧**。
    ///
    /// 读法：① "逐样本"证明**没有错位、没有丢帧、没有换源**；② "相邻帧差"证明**幅度尺度**
    /// 也对（⛔ 不是"文件非空"、⛔ 不是"长度对得上"）。
    #[test]
    fn recording_an_injected_ramp_reads_back_sample_by_sample() {
        let opts = options();
        let total_frames = (opts.seconds * opts.sample_rate as f32) as u64;
        // ⚠ **归一化步长**（管道吃的是 [-1, 1] 的值，⛔ 不是 LSB）：整段用掉 ±0.5 全幅
        // ⇒ 台阶清晰（每帧约 4369 LSB）、且**不越界**。
        // 早期试验版把这里的 `step` 写成 LSB 单位 ⇒ 全被钳到 ±1，实测踩过。
        let step = 0.5_f32 / total_frames as f32;
        // ⚠ 斜坡**居中**：`value = (frame - total/2) * step` ⇒ 首尾关于 0 对称。
        let half = total_frames as f64 / 2.0;
        let expected_of = |frame: u64| (frame as f64 - half) * f64::from(step);

        let path = scratch("ramp");
        let report = record_frames(&path, &opts, |frame| expected_of(frame) as f32)
            .expect("注入斜坡必须能落盘");
        assert_eq!(report.frames, total_frames, "写出的帧数必须与请求一致");
        assert_eq!(report.dropped, 0, "环够大 ⇒ 不许丢帧");
        assert_eq!(report.source, "injected-frames");

        let (samples, sample_rate, encoding) =
            yeban_render::wav::read_plain_wav_mono_f32(&path).expect("读回");
        assert_eq!(sample_rate, opts.sample_rate);
        assert!(
            encoding.contains(&format!("frames={total_frames}")),
            "读回描述必须点名帧数: {encoding}"
        );
        assert_eq!(
            samples.len() as u64,
            total_frames,
            "单声道读回 ⇒ 样本数 = 帧数（⛔ 不许少）"
        );

        // ① 逐样本比对（⛔ 不是抽查）。
        let mut worst = 0.0_f32;
        for (frame, got) in samples.iter().enumerate() {
            let want = expected_of(frame as u64) as f32;
            let diff = (got - want).abs() * FULL_SCALE;
            worst = worst.max(diff);
            assert!(
                diff <= TOLERANCE_LSB,
                "第 {frame} 帧偏离预期 {diff} 个 LSB（> {TOLERANCE_LSB}）"
            );
        }
        assert!(worst > 0.0, "抖动必须真的动过某个样本（否则容差没意义）");

        // ② 相邻帧的差 = 步长（± 抖动上限）⇒ 幅度尺度正确。
        // 步长的 **LSB** 表示（读回与预期都在归一化域，差要乘满标才成 LSB）。
        let want_delta = f64::from(step) * f64::from(FULL_SCALE);
        for frame in 100..(samples.len() - 100) {
            let delta =
                f64::from((samples[frame + 1] - samples[frame]).abs()) * f64::from(FULL_SCALE);
            assert!(
                (delta - want_delta).abs() <= f64::from(TOLERANCE_LSB),
                "第 {frame} 帧的增量 {delta} 必须约等于步长 {want_delta}"
            );
        }
    }

    /// ⭐ **判据 ②（控制臂）**：⛔ **不推进样本**（源恒为 0）⇒ 读回的必须是**全静音**
    /// （每个样本 |值| ≤ 抖动上限）。
    ///
    /// 没有这一条，判据 ① 的"逐样本对得上"可能只是**管道根本没在写**而读回的恰好也匹配。
    #[test]
    fn recording_without_injected_signal_reads_back_silence() {
        let opts = options();
        let path = scratch("silence");
        let report = record_frames(&path, &opts, |_frame| 0.0).expect("零源必须能落盘");
        let (samples, _rate, _enc) =
            yeban_render::wav::read_plain_wav_mono_f32(&path).expect("读回");
        assert_eq!(samples.len() as u64, report.frames);
        assert!(!samples.is_empty(), "控制臂必须真的产出一个文件");
        let peak = samples.iter().fold(0.0_f32, |max, s| max.max(s.abs())) * FULL_SCALE;
        assert!(
            peak <= TOLERANCE_LSB,
            "零注入 ⇒ 读回必须全静音（|峰值| ≤ 抖动上限），实测峰值 {peak} 个 LSB"
        );
    }
}

#[cfg(test)]
mod device_input_tests {
    use super::*;

    /// i24 满标（读回是归一化 `[-1, 1]`）。
    const FULL_SCALE: f32 = 8_388_608.0;
    /// ⚠ 与录音片同一条口径：管道**故意**带 TPDF 抖动（±1 LSB）⇒ 容差 2 LSB 是
    /// "抖动不可能超过"的上界，⛔ 不是放松到看不出错。
    const TOLERANCE_LSB: f32 = 2.0;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/mod-app-device-input");
        std::fs::create_dir_all(&dir).expect("建判据目录");
        dir.join(format!("{name}-{}.wav", std::process::id()))
    }

    fn options() -> RecordOptions {
        RecordOptions {
            seconds: 0.05,
            sample_rate: 48_000,
            channels: 2,
            capacity_frames: 48_000,
            drain_batch: 256,
            tone_hz: TEST_TONE_HZ,
        }
    }

    /// ⭐ **判据 ①（正对照）**：把**设备输入源**接成确定性斜坡 ⇒ 落盘后**每一个**读回样本
    /// 都等于那条斜坡（± 抖动上限）。
    ///
    /// ⚠ 走的是**产品路径**：`Recorder::start`（真 `RecordDrain` 线程）⇒ 停止 ⇒ 落盘
    /// ⇒ `read_plain_wav_mono_f32`（单声道读回 = 每帧一个样本）。
    #[test]
    fn device_input_ramp_is_recorded_sample_by_sample() {
        let opts = options();
        let step = 0.25 / 48_000.0;
        let path = scratch("ramp");
        let _ = std::fs::remove_file(&path);

        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &opts,
                Box::new(RampSource {
                    channels: opts.channels,
                    step,
                    produced: 0,
                }),
                0,
                // ⭐ 直接用 `Recorder` 的旧路 ⇒ 不给起录 tick（T-FIX-239）。
                None,
            )
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(400));
        let report = recorder.stop().expect("停录并落盘");

        let (samples, rate, _desc) =
            yeban_render::wav::read_plain_wav_mono_f32(&path).expect("读回 WAV");
        assert_eq!(rate, opts.sample_rate);
        assert!(
            samples.len() as u64 > 100,
            "必须真的录到一批样本（实测 {}）",
            samples.len()
        );
        assert_eq!(
            samples.len() as u64,
            report.frames,
            "读回样本数必须等于报告的帧数（单声道读回）"
        );

        // ⭐ **逐样本**比对（⛔ 不是"文件非空"、⛔ 不是"长度对得上"）。
        let mut worst = 0.0_f32;
        for (frame, got) in samples.iter().enumerate() {
            let want = frame as f32 * step;
            let diff = (got - want).abs() * FULL_SCALE;
            worst = worst.max(diff);
            assert!(
                diff <= TOLERANCE_LSB,
                "第 {frame} 帧偏离设备源的斜坡 {diff} 个 LSB（> {TOLERANCE_LSB}）"
            );
        }
        assert!(worst > 0.0, "抖动必须真的动过某个样本（否则容差没意义）");
        // ⭐ 幅度尺度也对：相邻帧的差就是斜坡步长（± 抖动上限）。
        let want_delta = step * FULL_SCALE;
        // ⚠ 容差是 **2 ×** 逐样本容差：相邻两帧各带 ±1 LSB 的**独立**抖动 ⇒
        // 差的误差上界是 4 LSB（不是 2）。实测踩过（第 397 帧差 2.3 LSB 被判红）。
        let delta_tolerance = TOLERANCE_LSB * 2.0;
        for frame in 10..(samples.len() - 10) {
            let delta = (samples[frame + 1] - samples[frame]).abs() * FULL_SCALE;
            assert!(
                (delta - want_delta).abs() <= delta_tolerance,
                "第 {frame} 帧的增量 {delta} 必须约等于步长 {want_delta}"
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    /// ⭐ **判据 ②（控制臂）**：把源接成**静音** ⇒ 落盘必须**全 0**。
    ///
    /// 没有这一条，判据 ① 可能只是"管道把噪声写成了斜坡"而恰好对上。
    #[test]
    fn device_input_silence_is_recorded_as_zero() {
        let opts = options();
        let path = scratch("silence");
        let _ = std::fs::remove_file(&path);

        let mut recorder = Recorder::new();
        recorder
            .start(
                &path,
                &opts,
                Box::new(SilenceSource {
                    channels: opts.channels,
                }),
                0,
                // ⭐ 直接用 `Recorder` 的旧路 ⇒ 不给起录 tick（T-FIX-239）。
                None,
            )
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(400));
        let report = recorder.stop().expect("停录并落盘");

        let (samples, _rate, _desc) =
            yeban_render::wav::read_plain_wav_mono_f32(&path).expect("读回 WAV");
        assert!(!samples.is_empty(), "控制臂必须真的录到一批样本");
        assert_eq!(samples.len() as u64, report.frames);
        let peak = samples.iter().fold(0.0_f32, |max, s| max.max(s.abs())) * FULL_SCALE;
        assert!(
            peak <= TOLERANCE_LSB,
            "静音源 ⇒ 读回必须全 0（|峰值| ≤ 抖动上限），实测峰值 {peak} 个 LSB"
        );
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod count_in_tests {
    use super::*;

    fn opts() -> RecordOptions {
        RecordOptions {
            seconds: 0.05,
            sample_rate: 48_000,
            channels: 2,
            capacity_frames: 480_000,
            drain_batch: 256,
            tone_hz: TEST_TONE_HZ,
        }
    }

    fn project_with_bars(bars: u8) -> yeban_model::YebanProjectV1 {
        let mut project = yeban_model::samples::filled_project();
        project.transport.count_in_bars = bars;
        project.bpm = 120.0;
        project.time_signature.numerator = 4;
        project
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/mod-app-count-in");
        std::fs::create_dir_all(&dir).expect("建判据目录");
        dir.join(format!("{name}-{}.wav", std::process::id()))
    }

    fn ramp() -> Box<dyn InputSource + Send> {
        Box::new(RampSource {
            channels: 2,
            step: 0.0001,
            produced: 0,
        })
    }

    /// ⭐ **判据 ①（纯函数、确定性）**：预备拍长度**算出**，⛔ 不靠墙钟。
    ///
    /// 1 小节 4/4 @120bpm ⇒ 4 拍 × 0.5 s = **2 s** ⇒ 48kHz 下 **96_000 帧**。
    #[test]
    fn count_in_frames_is_computed_from_the_project() {
        assert_eq!(
            count_in_frames(&project_with_bars(0), 48_000),
            0,
            "0 小节 ⇒ 0"
        );
        assert_eq!(
            count_in_frames(&project_with_bars(1), 48_000),
            96_000,
            "1 小节 4/4 @120bpm @48k ⇒ 96_000 帧"
        );
        assert_eq!(
            count_in_frames(&project_with_bars(2), 48_000),
            192_000,
            "2 小节 ⇒ 翻倍（线性）"
        );
        // ⚠ 非有限 / 非正 bpm ⇒ 退回 120（⛔ 不 panic、⛔ 不产出荒谬值）。
        let mut bad = project_with_bars(1);
        bad.bpm = 0.0;
        assert_eq!(count_in_frames(&bad, 48_000), 96_000, "bpm=0 ⇒ 退回 120");
    }

    /// ⭐ **判据 ①'''（T-FIX-2003599）**：预备拍帧数按**传入的工程采样率**换算。
    ///
    /// 1 小节 4/4 @120bpm = 2 s ⇒ 44.1 kHz 下 **88_200 帧**；
    /// 同一条工程换成 48 kHz ⇒ 96_000 帧。⛔ 不是恒按 48 kHz 算。
    #[test]
    fn count_in_frames_follow_the_project_sample_rate() {
        assert_eq!(
            count_in_frames(&project_with_bars(1), 44_100),
            88_200,
            "1 小节 4/4 @120bpm @44.1k ⇒ 88_200 帧"
        );
        assert_eq!(
            count_in_frames(&project_with_bars(1), 48_000),
            96_000,
            "同一工程 @48k ⇒ 96_000 帧（零回归）"
        );
    }

    /// ⭐ **判据 ①''（纯函数、确定性，T-FIX-623）**：拍号分母参与换算。
    ///
    /// 1 小节 6/8 @120bpm @48k ⇒ 6 个八分音符 = 3 个四分音符 = 1.5 s ⇒ **72_000 帧**；
    /// 1 小节 2/2 ⇒ 2 个二分音符 = 4 个四分音符 = 2 s ⇒ **96_000 帧**；
    /// 1 小节 3/8 ⇒ 3 个八分音符 = 1.5 个四分音符 = 0.75 s ⇒ **36_000 帧**。
    #[test]
    fn count_in_frames_include_the_time_signature_denominator() {
        let mut six_eight = project_with_bars(1);
        six_eight.time_signature.numerator = 6;
        six_eight.time_signature.denominator = 8;
        assert_eq!(
            count_in_frames(&six_eight, 48_000),
            72_000,
            "1 小节 6/8 @120bpm @48k ⇒ 72_000 帧（⛔ 不是 144_000）"
        );

        let mut two_two = project_with_bars(1);
        two_two.time_signature.numerator = 2;
        two_two.time_signature.denominator = 2;
        assert_eq!(
            count_in_frames(&two_two, 48_000),
            96_000,
            "1 小节 2/2 @120bpm @48k ⇒ 96_000 帧（⛔ 不是 48_000）"
        );

        let mut three_eight = project_with_bars(1);
        three_eight.time_signature.numerator = 3;
        three_eight.time_signature.denominator = 8;
        assert_eq!(
            count_in_frames(&three_eight, 48_000),
            36_000,
            "1 小节 3/8 @120bpm @48k ⇒ 36_000 帧（⛔ 不是 72_000）"
        );
    }

    /// ⭐ **判据 ①'（纯函数、确定性，T-FIX-239）**：预备拍的 **tick** 长度与
    /// `count_in_frames` 同口径 —— `bars × 拍号分子 × (4 ÷ 分母) × PPQ`。
    ///
    /// 1 小节 4/4 ⇒ 4 × 960 = **3840 tick**；2 小节 3/4 ⇒ 2 × 3 × 960 = 5760。
    /// 起录 tick = 起录时播放头 ＋ 这个数（⛔ 不是停录时播放头在哪）。
    #[test]
    fn count_in_ticks_is_computed_from_the_project() {
        assert_eq!(count_in_ticks(&project_with_bars(0)), 0, "0 小节 ⇒ 0");
        assert_eq!(
            count_in_ticks(&project_with_bars(1)),
            3840,
            "1 小节 4/4 ⇒ 3840 tick"
        );
        assert_eq!(
            count_in_ticks(&project_with_bars(2)),
            7680,
            "2 小节 ⇒ 翻倍（线性）"
        );
        let mut three_quarters = project_with_bars(2);
        three_quarters.time_signature.numerator = 3;
        assert_eq!(
            count_in_ticks(&three_quarters),
            5760,
            "2 小节 3/4 ⇒ 2 × 3 × 960 tick"
        );
    }

    /// ⭐ **判据 ①'''（纯函数、确定性，T-FIX-623）**：tick 长度同样看分母；
    /// 6/8 一小节 ⇒ 6 × (4/8) × 960 = **2880 tick**（不是 5760）。
    /// `4 × PPQ` 能整除所有合法分母，保持整数精确。
    #[test]
    fn count_in_ticks_include_the_time_signature_denominator() {
        let mut six_eight = project_with_bars(1);
        six_eight.time_signature.numerator = 6;
        six_eight.time_signature.denominator = 8;
        assert_eq!(
            count_in_ticks(&six_eight),
            2_880,
            "1 小节 6/8 ⇒ 2880 tick（⛔ 不是 5760）"
        );

        let mut two_two = project_with_bars(1);
        two_two.time_signature.numerator = 2;
        two_two.time_signature.denominator = 2;
        assert_eq!(
            count_in_ticks(&two_two),
            3_840,
            "1 小节 2/2 ⇒ 4 个四分音符 = 3840 tick（⛔ 不是 1920）"
        );

        let mut three_eight = project_with_bars(1);
        three_eight.time_signature.numerator = 3;
        three_eight.time_signature.denominator = 8;
        assert_eq!(
            count_in_ticks(&three_eight),
            1_440,
            "1 小节 3/8 ⇒ 1440 tick（⛔ 不是 2880）"
        );
    }

    /// ⭐ **判据 ②**：⭐ **预备拍期间⛔ 不产生录音内容** —— 且 ⭐ ⭐ **源仍被拉取**（"照拉、只不推"）。
    #[test]
    fn nothing_is_recorded_during_the_count_in_but_the_source_is_still_pulled() {
        let path = scratch("during");
        let _ = std::fs::remove_file(&path);
        let mut recorder = Recorder::new();
        // 预备拍长到本判据期间**走不完**（10 分钟）⇒ 全程处于预备拍。
        recorder
            .start(&path, &opts(), ramp(), 48_000 * 600, None)
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(300));

        let pulled = recorder.pulled_frames();
        assert!(
            pulled > 0,
            "⭐ “照拉、只不推”：预备拍期间**源必须仍被拉取**（实测 pulled={pulled}）"
        );
        let report = recorder.stop().expect("停录");
        assert_eq!(
            report.frames, 0,
            "⭐ 判据 ②：预备拍期间⛔ 不许产生任何录音内容（实测 {} 帧）",
            report.frames
        );
        assert_eq!(report.pushed, 0, "⛔ 不许推入任何帧");
        let _ = std::fs::remove_file(&path);
    }

    /// ⭐ **判据 ③**：预备拍**走完之后**按预期开始录。
    #[test]
    fn recording_starts_after_the_count_in_elapses() {
        let path = scratch("after");
        let _ = std::fs::remove_file(&path);
        let mut recorder = Recorder::new();
        // 预备拍很短（256 帧 ≈ 5.3 ms）⇒ 300 ms 之后必然已经在录。
        recorder
            .start(&path, &opts(), ramp(), 256, None)
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let report = recorder.stop().expect("停录");
        assert!(
            report.frames > 0,
            "⭐ 判据 ③：预备拍走完后必须**真的开始录**（实测 {} 帧）",
            report.frames
        );
        let _ = std::fs::remove_file(&path);
    }

    /// ⭐ **判据 ③'（T-FIX-752）**：预备拍在块中途结束时，首帧索引必须**恰好**
    /// 等于 `count_in_frames`，⛔ 不是块起点。
    ///
    /// `drain_batch = 1024`、`count_in = 2500`（非整数倍）：旧代码把
    /// `2048..3072` 整块推入 ⇒ 首帧是 2048；修后从块内偏移 452 开始 ⇒ 首帧 2500。
    /// `RampSource` 每帧值 = frame × 0.0001，因此首样本可直接读回判索引。
    #[test]
    fn first_recorded_frame_is_the_exact_count_in_boundary() {
        let path = scratch("exact-first-frame");
        let _ = std::fs::remove_file(&path);
        let mut options = opts();
        options.drain_batch = 1024;
        options.seconds = 0.5;
        let count_in = 2_500u64;
        let mut recorder = Recorder::new();
        recorder
            .start(&path, &options, ramp(), count_in, None)
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let report = recorder.stop().expect("停录并落盘");
        let (samples, _rate, _desc) =
            yeban_render::wav::read_plain_wav_mono_f32(&path).expect("读回 WAV");
        assert!(!samples.is_empty(), "必须真的录到样本");
        assert!(
            report.frames > 0,
            "必须真的落盘（实测 {} 帧）",
            report.frames
        );
        let expected = count_in as f32 * 0.0001;
        let actual = samples[0];
        assert!(
            (actual - expected).abs() <= 0.001,
            "首帧必须是 count_in 边界 {count_in}（预期样本 {expected}），实测 {actual}；             若实测约 0.2048 ⇒ 旧代码整块从第 2048 帧推入"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// ⭐ **判据 ④（控制臂，独立判据、走产品路径）**：⭐ **`count_in_bars = 0` ⇒ 立即开始录**。
    ///
    /// ⚠ 单独一条（第 46/47 条）：没有它，判据 ② 的"0 帧"可能只是**别的原因**（例如源没喂上）。
    #[test]
    fn without_a_count_in_recording_starts_immediately() {
        let path = scratch("nocountin");
        let _ = std::fs::remove_file(&path);
        let mut recorder = Recorder::new();
        recorder
            .start(&path, &opts(), ramp(), 0, None)
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let report = recorder.stop().expect("停录");
        assert!(
            report.frames > 0,
            "⭐ 控制臂：预备拍=0 ⇒ 必须**立即**开始录（实测 {} 帧）⇒ 判据 ② 的 0 帧是**因为预备拍**",
            report.frames
        );
        // ⚠ 同一条控制臂里的"纯函数"那一半：工程里 `count_in_bars = 0` ⇒ 算出的长度是 0。
        assert_eq!(
            count_in_frames(&project_with_bars(0), opts().sample_rate),
            0,
            "控制臂：工程 0 小节 ⇒ 长度 0"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// ⭐ **判据 ⑤（T-FIX-239）**：起录时给的 `start_tick` 原样带回报告
    /// （落点方按它摆放）；没给 ⇒ `None`，摘要里写 `<none>`。
    #[test]
    fn start_tick_is_carried_into_the_stop_report() {
        let path = scratch("starttick");
        let _ = std::fs::remove_file(&path);
        let mut recorder = Recorder::new();
        recorder
            .start(&path, &opts(), ramp(), 0, Some(12_345))
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(100));
        let report = recorder.stop().expect("停录");
        assert_eq!(
            report.start_tick,
            Some(12_345),
            "⭐ 起录时给的 tick 必须原样进报告（⛔ 不许被停录播放头覆盖）"
        );
        assert!(
            report.summary().contains("start-tick=12345"),
            "⭐ 摘要必须带上 start-tick（实测 {}）",
            report.summary()
        );
        let _ = std::fs::remove_file(&path);
    }

    /// ⭐ **判据 ⑥（T-FIX-239）**：没给 `start_tick` 的旧路 ⇒ 报告里是 `None`
    ///（落点方按停录播放头回落，旧口径）。
    #[test]
    fn start_tick_defaults_to_none_on_the_old_path() {
        let path = scratch("starttick-none");
        let _ = std::fs::remove_file(&path);
        let mut recorder = Recorder::new();
        recorder
            .start(&path, &opts(), ramp(), 0, None)
            .expect("起录");
        std::thread::sleep(std::time::Duration::from_millis(100));
        let report = recorder.stop().expect("停录");
        assert_eq!(
            report.start_tick, None,
            "⭐ 旧路没给起录 tick ⇒ 报告里必须是 None（⛔ 不许编一个 0）"
        );
        assert!(
            report.summary().contains("start-tick=<none>"),
            "⭐ 摘要必须如实写 <none>（实测 {}）",
            report.summary()
        );
        let _ = std::fs::remove_file(&path);
    }
}
