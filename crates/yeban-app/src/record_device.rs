//! ⭐ **真设备输入源 ＋ 可注入的工厂缝**（`[ARCH-REC-001]` 缺的最后一段：**谁在喂录音链**）。
//!
//! ## 本模块补的是什么（⛔ 不是"实现缺失"，是"接线缺失"）
//!
//! `[ARCH-REC-001]` 的三段链**早就建好了**（建环 ⇒ [`crate::record_wav::Recorder::push_block`]
//! ⇒ `RecordDrain` ⇒ 落盘），但**没有任何设备输入在喂它** ⇒ 产品按录音键录到的是一条
//! **合法的 24-bit 静音 WAV**。修复面只有一处：把源从"写死的
//! [`crate::record_wav::SilenceSource`]"换成**真设备源**，并让这条选择**可注入、可判**。
//!
//! ```text
//! cpal 回调线程 ──(yeban_engine::device::capture_callback)──▶ RecordSender
//!                                                               │ (无锁 SPSC 环)
//!                          ┌────────────────────────────────────┘
//!                          ▼
//!   DeviceInputSource { receiver: RecordReceiver, handle: InputStreamHandle }
//!                          │  next_block()：从 receiver 取整帧（空了 ⇒ 返回 0）
//!                          ▼
//!        Recorder 工作线程 ⇒ push_input_block ⇒ RecordDrain ⇒ 量化 24-bit ⇒ 落盘
//! ```
//!
//! ⚠ **两层环**（设备环 ＋ 录音环）是**设计如此**，不是冗余：设备回调的块长由**声卡**决定，
//! 而录音链的抽取批由 `RecordOptions::drain_batch` 决定；`DeviceInputSource` 就是这两条
//! 时钟之间的**唯一**接口（它跑在 [`crate::record_wav::Recorder`] 的后台线程上，
//! ⛔ 不在音频回调里 ⇒ 它的分配/加锁都不违反红线 7 —— 音频回调里**只有**
//! `yeban_engine::record::push_input_block`）。
//!
//! ## ⭐ 工厂缝（本模块对判据的承诺）
//!
//! 源**只能**经 [`InputSourceFactory`] 取得：
//!
//! - 产品实现：[`DeviceInputFactory`]（`negotiate_input` ＋ `open_input_named` ＋ `play`）；
//! - 显式静音腿：[`SilenceFactory`]（⭐ 保留既有 `SilenceSource`，⛔ 不删）；
//! - 判据实现：集成判据自己实现本 trait（返回脚本化假源 / 返回 `Err`），
//!   **⛔ 不读任何环境变量**（测量纪律第 6 条）。
//!
//! ## ⭐⭐ 裁决：默认 ＝ 真设备源；打不开就**响亮失败**
//!
//! ⛔ **绝不允许**"打不开设备 ⇒ 悄悄录静音"。打开失败一律 `Err(String)` ⇒
//! [`crate::record_wav::RecordError::Source`] ⇒ `host::apply_record_outcome(&ui, Some(文本))`
//! ＋ `stderr`，且**不产生文件、不置 `recording=true`**。
//!
//! ## ⭐ 静音的显式缝（⛔ 不是"没人喂"的偶然）
//!
//! 环境变量 [`RECORD_SOURCE_ENV`] 取**字面量** `silence` ⇒ 显式静音腿；**其它任何值**
//! （含拼错的）⇒ **真设备源**。⭐ 这个方向是刻意选的：拼错一个字母**不可能**把产品
//! 悄悄变成"录静音"（那正是本单要消灭的失败形态）—— 它只会退回到"打不开就响亮失败"。
//!
//! ⚠ 判据**不许**依赖这个环境变量：判据走 [`input_factory_for`]（把选择值当**参数**传进去，
//! 纯函数、可判）或直接注入自己的工厂实现。

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::device::{
    EndpointHealth, EngineConfig, InputStreamHandle, ShareMode, open_input_named_monitored,
};
use yeban_engine::input_monitor::{
    INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, InputMonitorControls, InputMonitorHandoverProducer,
    InputMonitorProducer, input_monitor_channel,
};
use yeban_engine::record::{RecordReceiver, RecordSender, record_channel};

use crate::record_wav::{
    CaptureHealth, InputBackendHealth, InputSource, RecordOptions, SilenceSource,
};

/// ⭐ **零帧持续多久开始重建捕获流**（毫秒；T-FIX-538）。
///
/// 取值理由：真设备回调的块长是几十毫秒量级，**连续** 800 ms 一帧不来已经不可能
/// 是正常抖动；再等下去只会让用户以为"录到了"。与输出侧"量子不前进就打 `stalled`"
/// 同一口径（那边按 1 Hz 看护，门槛同样是"明显不是在跑"）。
const CAPTURE_STALL_REBUILD_MS: u64 = 800;

/// 零帧期间**端点健康轮询**的间隔（毫秒）。
///
/// [`yeban_engine::device::InputEndpointProbe::poll`] 会枚举输入设备（有分配、要后端线程）⇒ ⛔ 不能每个
/// 1 ms 的拉取都问一次；250 ms 足够在"失效 → 重建"之间只多等一两拍。
const CAPTURE_POLL_INTERVAL_MS: u64 = 250;

/// 重建退避上限（毫秒）：与输出侧看护的 30 s 同口径（设备一时回不来时不打满枚举）。
const CAPTURE_REBUILD_BACKOFF_MAX_MS: u64 = 30_000;

/// 首次重建失败后的退避（毫秒），之后翻倍（1 s → 2 s → 4 s … 30 s）。
const CAPTURE_REBUILD_BACKOFF_BASE_MS: u64 = 1_000;

/// 两个时刻之间的毫秒数（饱和）。
fn elapsed_ms(now: Instant, since: Instant) -> u64 {
    u64::try_from(now.duration_since(since).as_millis()).unwrap_or(u64::MAX)
}

/// 端点健康 → **一行日志里的短原因**（`no-frames` / `invalidated:xrun` …）。
fn endpoint_reason(health: &EndpointHealth) -> String {
    match health {
        EndpointHealth::Ok => "no-frames".to_owned(),
        EndpointHealth::DefaultChanged { .. } => "default-changed".to_owned(),
        EndpointHealth::DeviceGone { .. } => "device-gone".to_owned(),
        EndpointHealth::Invalidated { kind } => format!("invalidated:{kind}"),
        EndpointHealth::Unknown => "unknown".to_owned(),
    }
}

/// ⭐ **输入监听交接的抽头**（T-FIX-2005449）：录制端生产者跨流开关的交接点。
///
/// 宿主（`EngineHost`）在构造期建好它（连同交接通道的生产端），经
/// [`DeviceInputFactory::with_monitor_tap`] 交给输入源工厂；工厂每次打开／重建
/// 输入流时新建一对监听抽头（生产端进捕获闭包、接收端经这里投递进运行时）。
///
/// ## 线程纪律
///
/// * `offer` / `retry_pending` 只在**控制线程**（打开／重建）与**录音工作线程**
///   （`next_block` 的重试）上跑，⛔ 不在音频回调里 —— 因此这里的 `Mutex` 与
///   "暂存满时丢掉旧接收端"都是合法的（旧接收端在非 RT 线程上释放，正是退役
///   队列的本职；音频线程上旧接收端只经退役环离开，见
///   [`yeban_engine::input_monitor`] 的安装步）。
/// * 锁中毒 ⇒ 拿里面的值继续用（`into_inner()`），⛔ 不 panic —— 抽头
///   绝不能把一次录音拖垮。
/// * `controls` 的 Arc 由宿主换代时经 [`Self::set_controls`] 更新（见
///   [`crate::engine_host::EngineHost`] 的 `sync_input_monitor_controls`）：
///   宿主的 Arc 每代换一次，抽头必须跟上**当前**那份 —— 旧 Arc 上的开关写入
///   再也到不了引擎，新流的监听门会按旧值错开／错关。
pub struct InputMonitorTap {
    /// 生产端门控读的开关 Arc（宿主换代时更新）。
    controls: Mutex<Arc<InputMonitorControls>>,
    /// 交接生产端 ＋ 暂存的接收端（一把锁管两样：重试与投递是同一段临界区）。
    handover: Mutex<InputMonitorHandoverState>,
}

/// `InputMonitorTap` 的可变态（锁内）。
struct InputMonitorHandoverState {
    /// 交接通道的生产端（宿主持有消费端，装进每一代运行时）。
    producer: InputMonitorHandoverProducer,
    /// 交接环满时暂存的接收端（至多一份 —— 新的取代旧的，⛔ 不排队）。
    pending: Option<RecordReceiver>,
}

impl std::fmt::Debug for InputMonitorTap {
    /// 手写 `Debug`：只暴露暂存的在场与否（接收端本身不展开）。
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pending = self
            .handover
            .lock()
            .map(|state| state.pending.is_some())
            .unwrap_or(false);
        formatter
            .debug_struct("InputMonitorTap")
            .field("pending", &pending)
            .finish_non_exhaustive()
    }
}

/// 锁中毒也照常用（拿里面的值继续，⛔ 不 panic）。
fn tap_lock<'lock, T>(mutex: &'lock Mutex<T>) -> std::sync::MutexGuard<'lock, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl InputMonitorTap {
    /// 建一个抽头（宿主构造期调）：`controls` 必须是宿主当时那份 Arc
    /// （⛔ 不是另建一份 —— 开关写入只认宿主那一份）。
    #[must_use]
    pub fn new(
        controls: Arc<InputMonitorControls>,
        producer: InputMonitorHandoverProducer,
    ) -> Arc<Self> {
        Arc::new(Self {
            controls: Mutex::new(controls),
            handover: Mutex::new(InputMonitorHandoverState {
                producer,
                pending: None,
            }),
        })
    }

    /// 当前的开关 Arc（建抽头对时用 —— 每次现取，⛔ 不缓存旧 Arc）。
    #[must_use]
    pub fn controls(&self) -> Arc<InputMonitorControls> {
        Arc::clone(&tap_lock(&self.controls))
    }

    /// 换代时跟上宿主的新 Arc（宿主 `sync_input_monitor_controls` 调）。
    pub fn set_controls(&self, controls: Arc<InputMonitorControls>) {
        *tap_lock(&self.controls) = controls;
    }

    /// 把一份新接收端投递进交接环。
    ///
    /// 先把暂存的那份重试投出去，再投新的；新的投不进去（环满）⇒ 暂存它。
    /// 暂存重试失败 ⇒ 旧的那份被新的取代（`Err` 里的接收端直接丢 ——
    /// 非 RT 线程，合法；旧流的接收端反正再也不会被装上，留着它只是占位）。
    /// **调用方（打开／重建／`next_block`）⛔ 不用检查返回值** —— 投不进去
    /// 自有暂存顶着，`next_block` 每拍重试。
    pub fn offer(&self, receiver: RecordReceiver) {
        let mut state = tap_lock(&self.handover);
        if let Some(pending) = state.pending.take() {
            // 重试失败 ⇒ 旧的被新的取代（见文档）；成功 ⇒ 继续投新的。
            let _ = state.producer.offer_or_return(pending);
        }
        if let Some(returned) = state.producer.offer_or_return(receiver) {
            state.pending = Some(returned);
        }
    }

    /// 重试暂存的那份（`next_block` 每拍调一次；空时是快路径空操作）。
    pub fn retry_pending(&self) {
        let mut state = tap_lock(&self.handover);
        if let Some(pending) = state.pending.take()
            && let Some(returned) = state.producer.offer_or_return(pending)
        {
            state.pending = Some(returned);
        }
    }

    /// 暂存里有没有接收端（诊断读数：0/1）。
    #[must_use]
    pub fn pending_count(&self) -> usize {
        usize::from(tap_lock(&self.handover).pending.is_some())
    }
}

const _: () = assert_send::<Arc<InputMonitorTap>>();

/// ⭐ **输入源工厂**（本单新增的**唯一**接线缝）。
///
/// 形如裁决 `#88` §2.2：`open(&options)` ⇒ 一个**活着**的源，或一条**人能读的**失败原因。
///
/// ⚠ 失败原因是 `String`（⛔ 不是 `DeviceError`）：这条缝要同时装下"设备打不开"
/// （`DeviceError`）与"协商到的配置与请求不符"（本模块自己的判断），
/// 而两者都要**原样**进界面的错误文本。
pub trait InputSourceFactory {
    /// 打开一个输入源。
    ///
    /// # Errors
    ///
    /// 打开失败（无默认输入设备 / 协商失败 / 流启动失败 / 协商结果与请求不符）。
    /// ⛔ **不许**用"返回静音源"来假装成功。
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String>;

    /// ⭐ 这条工厂的**如实**文案（落进 `RecordReport::source`，让"哪条腿"可读）。
    fn label(&self) -> &'static str {
        "input-source-factory(unlabelled)"
    }
}

/// ⭐ **T-FIX-759：输入源的后端健康读取缝**。
///
/// 只有真设备句柄有后端计数；内存源/判据假源不实现本 trait（走
/// [`InputSource::backend_health`] 的默认 0）。本 trait 只读原子量，⛔ 不重建流。
pub trait InputBackendHealthReader {
    /// 当前累计的后端健康读数。
    fn backend_health(&self) -> InputBackendHealth;
}

impl InputBackendHealthReader for InputStreamHandle {
    fn backend_health(&self) -> InputBackendHealth {
        let counts = self.backend_error_counts();
        let (endpoint_losses, _) = self.endpoint_losses();
        InputBackendHealth {
            errors: counts.total(),
            endpoint_losses,
            first_kind: counts.first.map(|info| info.kind_code()),
        }
    }
}

#[cfg(test)]
impl InputBackendHealthReader for () {
    fn backend_health(&self) -> InputBackendHealth {
        InputBackendHealth::default()
    }
}

/// 编译期证明：`InputStreamHandle` 是 `Send`（⇒ [`DeviceInputSource`] 能进录音线程）。
///
/// ⚠ 这条**必须**是编译期断言：`Recorder::start` 把源 move 进 `std::thread::spawn`
/// ⇒ 若句柄不是 `Send`，本模块根本编译不过（那时按裁决 §2 要**停手上报**，
/// ⛔ 不是改成 `Rc`/`unsafe` 绕过去）。
const fn assert_send<T: Send>() {}
const _: () = assert_send::<InputStreamHandle>();

/// ⭐ **产品实现：真设备源**（选定的输入设备 ⇒ `f32` 输入流 ⇒ `play()`）。
#[derive(Debug, Clone, Default)]
pub struct DeviceInputFactory {
    /// ⭐ 用户在「设置 → 音频」里选定的输入设备名（T-FIX-71）；
    /// `None` = 系统默认输入设备（现行为）。打开时经
    /// `open_input_named` 精确命中；不在场 ⇒ 响亮报错点名
    /// （走本工厂既有的 `Err(String)` 通道），⛔ 不静默改用默认设备。
    device_name: Option<String>,
    /// ⭐ 输入监听交接的抽头（T-FIX-2005449）：宿主在构造期建好、经
    /// [`Self::with_monitor_tap`] 交进来；`None` = 宿主没接监听
    /// （`Default` 直接构造 / 判据工厂）⇒ 本工厂的行为与修前**逐位相同**
    /// （开普通输入流，不建监听抽头、不投递）。
    monitor_tap: Option<Arc<InputMonitorTap>>,
}

impl DeviceInputFactory {
    /// 带设备选择的工厂（T-FIX-71）：`device_name` 来自设置里存过的
    /// 输入设备名；`None` = 系统默认输入设备。
    #[must_use]
    pub fn with_device_name(device_name: Option<String>) -> Self {
        Self {
            device_name,
            monitor_tap: None,
        }
    }

    /// 接上输入监听交接的抽头（T-FIX-2005449；宿主调，见
    /// [`crate::engine_host::EngineHost::input_monitor_tap`]）。
    #[must_use]
    pub fn with_monitor_tap(mut self, tap: Arc<InputMonitorTap>) -> Self {
        self.monitor_tap = Some(tap);
        self
    }

    /// 建一对监听抽头（生产端 + 接收端）；没接抽头 ⇒ `None`。
    ///
    /// 声道数是**调用方给的**（打开时 = 请求值，重开时 = 协商值 —— 与
    /// [`device_ring`] 同一条"环宽 = 协商值"纪律）；生产端进
    /// `open_input_named_monitored`，接收端由调用方在流 `play()` 成功后
    /// 经抽头投递（失败／未起播的流那一对直接丢，⛔ 不投递）。
    fn monitor_pair(&self, channels: u16) -> Option<(InputMonitorProducer, RecordReceiver)> {
        let tap = self.monitor_tap.as_ref()?;
        let controls = tap.controls();
        Some(input_monitor_channel(
            &controls,
            INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES,
            channels.max(1),
        ))
    }

    /// 本工厂打开输入流时要用的设备名（`None` = 系统默认）。
    #[must_use]
    pub fn device_name(&self) -> Option<&str> {
        self.device_name.as_deref()
    }
    /// 报告行 / 判据用的如实文案。
    pub const LABEL: &'static str = "device-input-stream";

    /// 请求引擎的配置（⭐ 与 `RecordOptions` 的映射，唯一处）。
    ///
    /// ⚠ 设备回调的**块长请求**用的是运行时量子 `DEFAULT_BLOCK_FRAMES`（128 帧），
    /// ⛔ **不是** `drain_batch`：后者是**控制侧抽取**的批大小（见 `Recorder` 的工作线程），
    /// 把它当设备缓冲请求会让输入延迟跟着抽取批走（默认 4096 帧 ≈ 85 ms）。
    #[must_use]
    pub fn engine_config(options: &RecordOptions) -> EngineConfig {
        Self::engine_config_for(options, options.channels.max(1))
    }

    /// 同上，但**显式**给声道数（`#130`：按**协商到的**声道数请求第二次开流）。
    #[must_use]
    fn engine_config_for(options: &RecordOptions, channels: u16) -> EngineConfig {
        EngineConfig {
            sample_rate: options.sample_rate,
            block_frames: DEFAULT_BLOCK_FRAMES as u32,
            channels: channels.max(1),
            share_mode: ShareMode::default(),
        }
    }
}

/// ⭐⭐ **设备环的唯一建法**（任务单 `#130`）：宽度是**协商到的**声道数，⛔ 不是请求值。
///
/// ## 为什么这一行也要是一个**可判**的函数（⛔ 不是包装癖）
///
/// `RecordSender::push_frame` 的契约是 `frame.len() == self.channels`，**不等就整帧拒收**
/// （`crates/yeban-record/src/lib.rs`：`if frame.len() != channels { return false }`），
/// 而设备回调是按**设备**的声道数切块推的（`capture_callback(..., negotiated.channels)`）。
/// 因此"环的宽度"与"回调的宽度"只要差一位 ⇒ **每一帧都被拒收、环永远是空的**，
/// 而外部读数恰好是：设备打开成功、`play()` 成功、**拉到 0 帧**、落一条 **0 帧** WAV
/// —— 也就是人类报的"GUI 录音没用"（`#130` 的实测形态）。
///
/// ⚠ 本函数就是那条不变式的**唯一**落点：调用方**必须**把 `negotiated.channels` 传进来。
fn device_ring(options: &RecordOptions, channels: u16) -> (RecordSender, RecordReceiver) {
    record_channel(options.capacity_frames.max(1), channels.max(1))
}

impl InputSourceFactory for DeviceInputFactory {
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String> {
        let requested = options.channels.max(1);
        // ⭐⭐ **环的宽度必须 ＝ 协商到的声道数**（任务单 `#130`）。
        //
        // 协商发生在 [`open_input_named`] **内部**，而它又**要求**先把发送端交进来 ⇒
        // "先问协商、再建环"这条路只有两条腿：
        //   ① 按**请求**声道建环试开一次（设备与请求一致 ⇒ 就是这一次，⛔ 不开第二次）；
        //   ② 协商结果不同 ⇒ ⭐ **按协商值重建环并重开一次**。
        // 为什么不能凑合：`push_frame` 的 `frame.len() != channels` 会**逐帧拒收**
        // （见 [`device_ring`] 的文档）⇒ 拉到 0 帧、落 0 帧 WAV、人看到"录了没用"。
        // 第一次那条流**从未 `play()`** ⇒ 丢掉它不占用设备（引擎自己的
        // `opening_the_default_input_device_never_panics` 用的就是这条生命期口径）。
        let (sender, receiver) = device_ring(options, requested);
        // ⭐ T-FIX-2005449：监听抽头对与录音环**同时**建（声道数 = 请求值）；
        // 生产端进捕获闭包（`monitor = None` ⇒ 与旧 `open_input_named` 逐位相同），
        // 接收端在流 `play()` 成功后才经抽头投递（见下面的投递点）。
        let (monitor_producer, monitor_receiver) = match self.monitor_pair(requested) {
            Some((producer, receiver)) => (Some(producer), Some(receiver)),
            None => (None, None),
        };
        let handle = open_input_named_monitored(
            &Self::engine_config_for(options, requested),
            sender,
            monitor_producer,
            self.device_name.as_deref(),
        )
        .map_err(|error| format!("打开输入设备失败（{error}）"))?;
        // ⭐⭐ **协商结果的两条路，区别对待（都有实测依据）**：
        //
        // ① **通道数不同 ⇒ 照设备说的录**（⛔ 不拒绝、⛔ 不偷偷升降混）。
        //    `negotiate` 的既定政策是"立体声不足时接受设备的默认通道数"—— macOS 的内建
        //    麦克风就是 **1** 声道。若这里拒绝，产品在这台机器上**永远录不了音**
        //    （实测：本机 `transport-record-button` 的 Tier-1 判据就是这样红的），
        //    而那正是本单要消灭的"按录音键没声音"。源的 `channels()` 因此报**协商值**，
        //    由 [`crate::record_wav::Recorder`] 用它建环/切块/写 WAV 头 ⇒ 落一条**单声道**
        //    WAV（"如实"，⛔ 不是把 1 声道复制成 2 声道的假立体声）。
        //    ⚠ 不做降混/上混：本仓对"怎么混"**没有裁决**（`yeban-render` 的
        //    `read_plain_wav_mono_f32` 文档同款措辞）。
        //
        // ② **采样率不同 ⇒ 在抽取侧做采样率转换**（T-FIX-72，取代旧的响亮拒绝）。
        //    旧拒绝的理由不是洁癖：WAV 头的采样率与**预备拍帧数**都是按
        //    `RecordOptions::sample_rate` 算的（`host::wire_record` 的
        //    `count_in_frames`），静默按设备率落盘会让音高/时长与预备拍**双重错位**。
        //    但 44100-only 输入设备在真实环境里同样常见，拒绝等于录不了 ——
        //    与输出腿同一个裁决（T-FIX-72）：**转换**正面解决错位：设备环里是
        //    **设备率**帧，[`DeviceInputSource::next_block`] 交出去之前先换成
        //    **请求率** ⇒ WAV 头与预备拍数的都是 `next_block` 交出去的帧，
        //    口径自洽。转换器在这里构造（分配只在打开期），推进在录音工作
        //    线程上（⛔ 不在音频回调里，不受红线 7 约束）。转换状态由协商
        //    结果如实携带（`resampling()`），⛔ 不是静默转换。
        let negotiated = *handle.negotiated();
        let (receiver, handle, negotiated, monitor_receiver) = if negotiated.channels.max(1)
            == requested
        {
            (receiver, handle, negotiated, monitor_receiver)
        } else {
            // ① 的第一半：设备的声道数与请求值不同 ⇒ **按协商值重建环**。
            let channels = negotiated.channels.max(1);
            drop(handle);
            // ⭐ T-FIX-2005449：第一对监听抽头**不投递** —— 它的生产端随
            // 未起播的流一起丢（流从未 `play()`，一帧都没推过监听环）。
            drop(monitor_receiver);
            let (sender, receiver) = device_ring(options, channels);
            // ⭐ 第二对按**协商值**建（与录音环同宽 —— 回调按设备声道数切块推监听环，
            // 宽度差一位 ⇒ 监听帧逐帧拒收，与 `#130` 同一条缺陷）。
            let (monitor_producer, monitor_receiver) = match self.monitor_pair(channels) {
                Some((producer, receiver)) => (Some(producer), Some(receiver)),
                None => (None, None),
            };
            let handle = open_input_named_monitored(
                &Self::engine_config_for(options, channels),
                sender,
                monitor_producer,
                self.device_name.as_deref(),
            )
            .map_err(|error| format!("按设备协商到的 {channels} 声道重开输入流失败（{error}）"))?;
            // ⭐ 第二次协商必须与第一次**逐项一致**（否则环的宽度又和回调宽度分叉，
            // 转换器的两侧率也会跟着分叉）。
            let again = *handle.negotiated();
            if again.channels.max(1) != channels
                || again.sample_rate != negotiated.sample_rate
                || again.source_rate != negotiated.source_rate
            {
                return Err(format!(
                    "输入设备的第二次协商（{} 声道 / 设备 {} Hz / 工程 {} Hz）与第一次\
                     （{channels} 声道 / 设备 {} Hz / 工程 {} Hz）不一致 ⇒ 拒绝录音\
                     （环的宽度必须与设备回调的宽度逐位一致）",
                    again.channels,
                    again.sample_rate,
                    again.source_rate,
                    negotiated.sample_rate,
                    negotiated.source_rate
                ));
            }
            (receiver, handle, again, monitor_receiver)
        };
        // ⚠ **必须 `play()`**：`InputStreamHandle` 只是"流在场"，不起播 ⇒ 回调一帧都不来。
        handle
            .play()
            .map_err(|error| format!("启动输入流失败（{error}）"))?;
        // ⭐ T-FIX-2005449：流已起播 ⇒ 现在才把最终的监听接收端投递进交接环
        // （投不进去时抽头暂存它，`next_block` 每拍重试；`open` 本身不因此失败 ——
        //  监听是叠加路，⛔ 不许因为交接环一时满了就让整次录音打不开）。
        if let (Some(tap), Some(receiver)) = (self.monitor_tap.as_ref(), monitor_receiver) {
            tap.offer(receiver);
        }
        // ⭐ 声道数**取自环本身**（`DeviceInputSource::new`）：源报的宽度与环的宽度
        // 因此在结构上不可能分叉 ⇒ `#130` 那条"逐帧拒收"的缺陷无法再出现。
        //
        // ⭐ T-FIX-538：**先**取端点探针（它克隆三样值，不借用句柄）⇒ 句柄交给源之后
        // 看护仍能读端点健康。
        let probe = handle.endpoint_probe();
        let mut source = DeviceInputSource::new(receiver, handle);
        // ⭐ T-FIX-2005449：把抽头交给源 —— `next_block`（录音工作线程）每拍
        // 重试暂存的投递（交接环满时那一拍的 `offer` 没进去）。
        if let Some(tap) = self.monitor_tap.as_ref() {
            source.attach_monitor_tap(Arc::clone(tap));
        }
        // ⭐ 转换器按**最终**协商结果挂：设备率 → 请求率；等率 ⇒ `None`（直通）。
        source.attach_converter(yeban_engine::resample::RateConverter::new(
            negotiated.sample_rate,
            options.sample_rate,
            negotiated.channels,
        ));
        // ⭐⭐ **捕获看护**（T-FIX-538）：端点失效或零帧超门槛时按**同一份**打开参数
        // 重建输入流。重建器只做"建环 → 开流 → 校验协商 → `play()`"——
        // 协商结果必须与原流逐项一致，否则环宽 / 转换器会分叉（⛔ 宁可响亮失败）。
        let rebuild_options = *options;
        let rebuild_device = self.device_name.clone();
        let expected = negotiated;
        let rebuild_tap = self.monitor_tap.clone();
        source.attach_supervisor(
            move || probe.poll(),
            Box::new(
                move |channels: u16| -> Result<(RecordReceiver, InputStreamHandle), String> {
                    let (sender, receiver) = device_ring(&rebuild_options, channels);
                    // ⭐ T-FIX-2005449：重建流也新建一对监听抽头（与 `open` 同款：
                    // 生产端进捕获闭包，接收端在 `play()` 成功后投递；重建失败／
                    // 协商不一致 ⇒ 这一对直接丢，⛔ 不投递）。
                    let (monitor_producer, monitor_receiver) = match rebuild_tap.as_ref() {
                        Some(tap) => {
                            let controls = tap.controls();
                            let (producer, receiver) = input_monitor_channel(
                                &controls,
                                INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES,
                                channels.max(1),
                            );
                            (Some(producer), Some(receiver))
                        }
                        None => (None, None),
                    };
                    let handle = open_input_named_monitored(
                        &DeviceInputFactory::engine_config_for(&rebuild_options, channels),
                        sender,
                        monitor_producer,
                        rebuild_device.as_deref(),
                    )
                    .map_err(|error| format!("重建输入流失败（{error}）"))?;
                    let again = *handle.negotiated();
                    if again.channels.max(1) != channels
                        || again.sample_rate != expected.sample_rate
                        || again.source_rate != expected.source_rate
                    {
                        return Err(format!(
                            "重建后的协商（{} 声道 / 设备 {} Hz / 工程 {} Hz）与原流\
                             （{channels} 声道 / 设备 {} Hz / 工程 {} Hz）不一致 ⇒ 拒绝换流\
                             （环的宽度与转换器会分叉）",
                            again.channels,
                            again.sample_rate,
                            again.source_rate,
                            expected.sample_rate,
                            expected.source_rate
                        ));
                    }
                    handle
                        .play()
                        .map_err(|error| format!("重建后启动输入流失败（{error}）"))?;
                    if let (Some(tap), Some(receiver)) = (rebuild_tap.as_ref(), monitor_receiver) {
                        tap.offer(receiver);
                    }
                    Ok((receiver, handle))
                },
            ),
        );
        Ok(Box::new(source))
    }

    fn label(&self) -> &'static str {
        Self::LABEL
    }
}

/// 端点健康探针的闭包形态（T-FIX-538）：见
/// [`DeviceInputSource::attach_supervisor`]。抽成别名只为把可读性留在**名字**上，
/// 语义就是"问一次端点还在不在"。
pub type CaptureProbeFn = Box<dyn FnMut() -> EndpointHealth + Send>;

/// 重建器的闭包形态（T-FIX-538）：按当前声道数重开设备流，交出新的
/// `(环接收端, 句柄)`，失败给一条人能读的原因。
pub type CaptureRebuildFn<H> = Box<dyn FnMut(u16) -> Result<(RecordReceiver, H), String> + Send>;

/// ⭐ **真设备输入源**：**同时持有**设备环的接收端与已打开的输入流句柄。
///
/// ## ⚠ 为什么句柄必须是**字段**（不是"打开完就丢"）
///
/// `InputStreamHandle` 一丢，`cpal` 流就析构 ⇒ 回调停 ⇒ 环永远空。⭐ 因此
/// `handle` 的所有权**必须**跟着源活（源的寿命 = 录音会话的寿命）。
///
/// ## ⭐ `next_block` 的口径（写清楚，可判）
///
/// - **有数据**：从设备环取**整整 `min(frames, out 容得下的帧数)` 帧**，按**交错**写进 `out`，
///   返回取到的**帧**数；
/// - **环空**（设备还没喂上来 / 已被下一块取走）：返回 **0**，⛔ **不补静音**。
///   ⭐ 理由：补静音会把"设备没喂上"伪装成**内容**（本单要消灭的正是这种伪装），
///   而调用方（[`crate::record_wav::Recorder`] 的工作线程）对 0 的语义是
///   "这一轮没有数据，下一轮再问" —— 预备拍因此按**帧**计数而不是按墙钟（正确）。
pub struct DeviceInputSource<H> {
    /// 设备回调填的那一半的接收端。
    receiver: RecordReceiver,
    /// ⭐ **生命期事实**：这个字段在场 = 流在跑（见类型文档）。
    handle: H,
    /// 声道数（⭐ **恒等于环的声道数**：`new` 从 `receiver.channels()` 取，
    /// ⛔ 不是调用方另报一个数 —— 两者分叉就是 `#130` 的"逐帧拒收、拉到 0 帧"）。
    channels: u16,
    /// ⭐ **采样率转换器**（T-FIX-72）：设备率 ≠ 请求率时由工厂在打开后经
    /// [`DeviceInputSource::attach_converter`] 挂上；`next_block` 据此把
    /// **设备率**帧换成**请求率**帧再交出去。`None` = 等率直通（现行为）。
    converter: Option<yeban_engine::resample::RateConverter>,
    /// ⭐ **输入监听交接的抽头**（T-FIX-2005449）：工厂在打开后经
    /// [`DeviceInputSource::attach_monitor_tap`] 装上；`None` = 没接监听
    /// （判据假源 / 静音腿 / 旧工厂）⇒ `next_block` 只做拉帧，行为与修前逐字相同。
    monitor_tap: Option<Arc<InputMonitorTap>>,
    /// ⭐ **端点健康探针**（T-FIX-538）：真设备腿由工厂经
    /// [`DeviceInputSource::attach_supervisor`] 装上；判据/静音腿没有。
    ///
    /// ⚠ 探针只读"端点还在不在"，**不**读"帧有没有在来"—— 后者由本类型的零帧计时
    /// （`stall_since`）判，两者合成重建决策（本机实测：端点失效时健康仍可能是 `Ok`，
    /// 只有帧停止这一条读数会变）。
    ///
    /// 形态是**闭包**（⛔ 不是写死的 `yeban_engine::device::InputEndpointProbe`）：产品传
    /// `move || probe.poll()`，判据可以注入脚本化的健康序列 —— 两者都走同一条看护。
    probe: Option<CaptureProbeFn>,
    /// ⭐ **重建器**（T-FIX-538）：按**当前**声道数重开设备流，交出新的
    /// `(环接收端, 句柄)`；失败给一条人能读的原因。
    ///
    /// 为什么是闭包而不是本类型自己调 `open_input_named`：重建要知道**打开时的设备
    /// 选择与请求配置**，那些属于工厂（`DeviceInputFactory`），⛔ 不属于"拉帧"的源。
    rebuild: Option<CaptureRebuildFn<H>>,
    /// ⭐ 重建记账（T-FIX-538）：进 [`CaptureHealth`] ⇒ `RecordReport::capture`。
    capture: CaptureHealth,
    /// 当前**零帧段**的起点（`next_block` 连续返回 0 的第一拍）。
    stall_since: Option<Instant>,
    /// 上次问端点健康的时刻（节流：枚举设备有分配）。
    last_poll: Option<Instant>,
    /// 下次允许重建的时刻（指数退避）。
    next_rebuild_at: Option<Instant>,
    /// 当前退避（毫秒；重建成功后归零）。
    rebuild_backoff_ms: u64,
    /// 重建成功、等帧恢复的时刻（用于打 `state=recovered` 那一行）。
    awaiting_recovery: Option<Instant>,
}

/// 手写 `Debug`（⛔ 不用 derive）：看护的两个字段是 `dyn FnMut`，本来就没有 `Debug`；
/// 打印它们的**在场与否**足够判"这条源装没装看护"。
impl<H: std::fmt::Debug> std::fmt::Debug for DeviceInputSource<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceInputSource")
            .field("channels", &self.channels)
            .field("handle", &self.handle)
            .field("resampling", &self.converter.is_some())
            .field("supervised", &self.probe.is_some())
            .field("monitor_tap", &self.monitor_tap.is_some())
            .field("capture", &self.capture)
            .finish()
    }
}

impl<H> DeviceInputSource<H> {
    /// 组装一个设备源（⭐ `handle` 的所有权交给本类型）。
    ///
    /// ⭐ **声道数的唯一来源是环**（`#130`）：`RecordSender::push_frame` 按**环**的声道数
    /// 判"整帧"（`frame.len() != channels` ⇒ 拒收），而设备回调按**设备**的声道数切块。
    /// 因此让"源报的宽度"与"环的宽度"在类型构造处**结构上相等**，是这条链唯一的
    /// 正确形状 —— 任何"另传一个 channels 参数"的写法都把分叉重新变成可能。
    #[must_use]
    pub fn new(receiver: RecordReceiver, handle: H) -> Self {
        let channels = receiver.channels().max(1);
        Self {
            receiver,
            handle,
            channels,
            converter: None,
            monitor_tap: None,
            probe: None,
            rebuild: None,
            capture: CaptureHealth::default(),
            stall_since: None,
            last_poll: None,
            next_rebuild_at: None,
            rebuild_backoff_ms: 0,
            awaiting_recovery: None,
        }
    }

    /// ⭐ **装上监听抽头**（T-FIX-2005449）：真设备腿由工厂在打开后调；
    /// 判据的假源、显式静音腿不装 ⇒ 它们的 `next_block` 只做拉帧。
    ///
    /// 装上之后，`next_block`（录音工作线程，⛔ 不是音频回调）每拍重试一次
    /// 暂存的投递 —— 交接环满的那一拍 `offer` 没进去的接收端，在这里补上。
    pub fn attach_monitor_tap(&mut self, tap: Arc<InputMonitorTap>) {
        self.monitor_tap = Some(tap);
    }

    /// ⭐ **装上看护**（T-FIX-538）：端点探针 ＋ 重建器。
    ///
    /// 只有**真设备腿**（`DeviceInputFactory::open`）会装；判据的假源、显式静音腿
    /// 不装 ⇒ 它们的 `next_block` 只做拉帧，行为与修前逐字相同。
    ///
    /// 装上之后，`next_block` 在**连续零帧**时按
    /// [`CAPTURE_STALL_REBUILD_MS`] 的门槛问一次端点健康并重建流：
    ///
    /// - 端点失效（`needs_rebuild()`）**或**零帧超门槛 ⇒ 重建（两条都触发：本机实测的
    ///   失效形态是"只报 XRun、健康仍 Ok、帧永久停"，只靠健康读数抓不到）；
    /// - 重建失败 ⇒ 指数退避重试，并把次数与原因记进 [`CaptureHealth`]（⛔ 不静默停帧）。
    pub fn attach_supervisor<P>(&mut self, probe: P, rebuild: CaptureRebuildFn<H>)
    where
        P: FnMut() -> EndpointHealth + Send + 'static,
    {
        self.probe = Some(Box::new(probe));
        self.rebuild = Some(rebuild);
    }

    /// ⭐ 挂上采样率转换器（T-FIX-72）：由工厂在打开设备、协商落定后调用。
    ///
    /// ⛔ 只能在录音开始前挂：`next_block` 的帧数记账（WAV 帧数、预备拍）
    /// 全部以"交出去的是请求率帧"为前提，中途换转换器会让记账错位。
    /// `None` = 等率直通。
    pub fn attach_converter(&mut self, converter: Option<yeban_engine::resample::RateConverter>) {
        self.converter = converter;
    }

    /// 当前挂着的转换器（控制面/判据读两侧采样率与帧数记账）。
    #[must_use]
    pub const fn converter(&self) -> Option<&yeban_engine::resample::RateConverter> {
        self.converter.as_ref()
    }

    /// ⭐ **转换路径的抽取**（T-FIX-72）：设备环里是**设备率**帧，逐帧喂
    /// 转换器、把**请求率**帧排进 `out`，满 `want` 帧或环空为止，返回
    /// 排出的帧数（可 < `want`，与直通路径"环空返回实数"同口径）。
    ///
    /// 每轮先估一个够用的环帧数（`剩余 × in/out + 窗长 + 2`）再抽，⛔ 不把
    /// 整个环一次抽干（两层环的节拍见模块文档）；转换器自带待排输出，
    /// 本轮没排完的下一轮先排，顺序不乱。
    fn next_block_converted(&mut self, want: usize, out: &mut [f32]) -> usize {
        let channels = usize::from(self.channels.max(1));
        // ⭐ T-FIX-2004536：只把 `want` 帧的窗口交给转换器 —— `drain_ready`
        // 按 `out.len() / channels` 计容量，整块传过去会在 `out` 容量大于
        // `want` 时写穿请求帧数（`want` 之后的样本被改写、返回帧数超过 `want`）。
        // `want <= out.len() / channels` 由 `next_block` 保证 ⇒ 切片不越界。
        let out = &mut out[..want * channels];
        let mut filled = 0usize;
        while filled < want {
            let (in_rate, out_rate) = {
                let converter = self.converter.as_ref().expect("转换路径必有转换器");
                (converter.in_rate(), converter.out_rate())
            };
            let remaining = (want - filled) as u64;
            let estimate = (remaining * u64::from(in_rate) / u64::from(out_rate)) as usize
                + yeban_engine::resample::RESAMPLER_TAPS
                + 2;
            let converter = self.converter.as_mut().expect("转换路径必有转换器");
            let got = self.receiver.drain_frames(estimate, |frame| {
                // ⭐ T-FIX-2004536：回调校验 —— 喂进转换器的帧宽必须等于转换器的
                // 通道数（`push_frame` 只在 debug 断言这一条）；不一致响亮报错，
                // ⛔ 不静默凑合（错位会写坏转换器的环形历史）。
                assert_eq!(
                    frame.len(),
                    converter.channels() as usize,
                    "录音重采样：设备帧宽 {} 与转换器通道数 {} 不一致，拒绝继续",
                    frame.len(),
                    converter.channels()
                );
                converter.push_frame(frame, out, &mut filled);
            });
            if got == 0 {
                break;
            }
        }
        filled
    }

    /// 已打开的设备句柄（⭐ 控制面用：读协商结果 / `backend_errors`）。
    #[must_use]
    pub const fn handle(&self) -> &H {
        &self.handle
    }

    /// 设备环自己的声道数（⭐ 判据用来钉住"与 `channels()` 一致"）。
    #[must_use]
    pub fn receiver_channels(&self) -> u16 {
        self.receiver.channels()
    }
}

impl<H: InputBackendHealthReader> InputSource for DeviceInputSource<H> {
    fn backend_health(&self) -> InputBackendHealth {
        self.handle.backend_health()
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize {
        let got = self.pull_block(frames, out);
        // ⭐ T-FIX-2005449：拉完这一拍重试暂存的监听投递（录音工作线程上跑，
        // ⛔ 不在音频回调里；空时是快路径空操作）。
        if let Some(tap) = self.monitor_tap.as_ref() {
            tap.retry_pending();
        }
        // ⭐ T-FIX-538：拉完这一拍立刻过一遍捕获看护（零帧计时 → 端点健康 → 重建）。
        self.track_capture(got);
        got
    }

    fn label(&self) -> &'static str {
        DeviceInputFactory::LABEL
    }

    fn capture_health(&self) -> CaptureHealth {
        // ⚠ 只交**源的记账**（重建次数/失败）；`wall_ms` / `stalled_ms` 由
        // `Recorder` 的工作线程按它自己的窗口覆盖 —— 源不知道录音何时开始。
        self.capture.clone()
    }
}

impl<H> DeviceInputSource<H> {
    /// 真正的一次拉取（T-FIX-72 的两条路都在这里；看护不计入本函数）。
    fn pull_block(&mut self, frames: usize, out: &mut [f32]) -> usize {
        let channels = usize::from(self.channels.max(1));
        let capacity_frames = out.len() / channels;
        let want = frames.min(capacity_frames);
        if want == 0 {
            return 0;
        }
        // ⭐ T-FIX-72：挂了转换器 ⇒ 环里是设备率帧，先换成请求率再交出去
        //（WAV 头与预备拍只认请求率，见 `open` 的 ② 号口径）。
        if self.converter.is_some() {
            return self.next_block_converted(want, out);
        }
        let mut written = 0usize;
        let got = self.receiver.drain_frames(want, |frame| {
            let base = written * channels;
            // ⚠ `frame.len()` 恒等于环的声道数；`width` 只是把"越界写"变成不可能。
            let width = frame.len().min(channels);
            out[base..base + width].copy_from_slice(&frame[..width]);
            written += 1;
        });
        // `drain_frames` 的契约：`f` 恰好被调用返回值那么多次。
        debug_assert_eq!(got, written, "drain_frames 的返回值必须等于回调次数");
        got
    }

    /// ⭐ **捕获看护**（T-FIX-538）：零帧计时 → 门槛到了问端点 → 需要就重建。
    ///
    /// 只在**录音工作线程**上跑（`next_block` 的唯一调用方），⛔ 不在音频回调里。
    fn track_capture(&mut self, frames: usize) {
        let now = Instant::now();
        if frames > 0 {
            self.stall_since = None;
            // 重建过 ⇒ 帧恢复了，打一行收尾（重建次数与"重建到复帧"的时延进同一行；
            // 缺帧总时长在 `state=rebuild` 那行的 `frame-gap-ms`）。
            if let Some(since) = self.awaiting_recovery.take() {
                eprintln!(
                    "DEVICE-ENDPOINT direction=input state=recovered recovery-ms={} \
rebuilds={} rebuild-failures={}",
                    elapsed_ms(now, since),
                    self.capture.rebuilds,
                    self.capture.rebuild_failures,
                );
            }
            self.rebuild_backoff_ms = 0;
            self.next_rebuild_at = None;
            return;
        }
        let since = *self.stall_since.get_or_insert(now);
        let stalled_ms = elapsed_ms(now, since);
        self.supervise(now, stalled_ms);
    }

    /// 零帧期间的决策：到门槛就问端点；端点要重建**或**零帧超门槛 ⇒ 重建。
    fn supervise(&mut self, now: Instant, stalled_ms: u64) {
        // 没装看护（判据假源 / 静音腿）⇒ 什么都不做（行为与修前逐字相同）。
        if self.probe.is_none() {
            return;
        }
        if stalled_ms < CAPTURE_STALL_REBUILD_MS {
            return;
        }
        // 节流：枚举设备有分配；退避未到点也不再试。
        if self.last_poll.is_some_and(|at| {
            now.duration_since(at) < Duration::from_millis(CAPTURE_POLL_INTERVAL_MS)
        }) {
            return;
        }
        if self.next_rebuild_at.is_some_and(|at| now < at) {
            return;
        }
        self.last_poll = Some(now);
        let health = match self.probe.as_mut() {
            Some(probe) => probe(),
            None => return,
        };
        // ⚠ 端点健康**不是**唯一触发条件：本机实测（`ISS-MWWZ84O9-74AE6F`）失效时
        // 后端只报 `XRun`（12，不是端点失效种类）、设备 id 仍在 ⇒ 健康读数是 `Ok`，
        // 而帧永久不再增长。因此"零帧超门槛"本身也触发重建，`reason=` 如实写 `no-frames`。
        self.rebuild_stream(now, &health, stalled_ms);
    }

    /// 重建捕获流；失败按指数退避重试，**如实记账**（⛔ 不静默停帧）。
    fn rebuild_stream(&mut self, now: Instant, health: &EndpointHealth, stalled_ms: u64) {
        let Some(rebuild) = self.rebuild.as_mut() else {
            // 有探针却没重建器 ⇒ 配置错误，如实记一次失败（不假装恢复）。
            self.capture.rebuild_failures = self.capture.rebuild_failures.saturating_add(1);
            self.capture.last_rebuild_error = Some("捕获源装了端点探针但没有重建器".to_owned());
            self.back_off(now);
            return;
        };
        self.capture.rebuilds = self.capture.rebuilds.saturating_add(1);
        match rebuild(self.channels) {
            Ok((receiver, handle)) => {
                self.receiver = receiver;
                self.handle = handle;
                self.rebuild_backoff_ms = 0;
                // ⭐ 新流也要有**自己的**观察窗：否则"旧零帧段"的计时会让下一拍立刻再重建
                // （新回调还没开始推帧就会被判死）⇒ 窗口从重建这一刻重新算。
                self.stall_since = Some(now);
                self.next_rebuild_at = Some(now + Duration::from_millis(CAPTURE_STALL_REBUILD_MS));
                self.awaiting_recovery = Some(now);
                eprintln!(
                    "DEVICE-ENDPOINT direction=input state=rebuild action=reopen ok=1 \
attempt={} reason={} frame-gap-ms={stalled_ms}",
                    self.capture.rebuilds,
                    endpoint_reason(health),
                );
            }
            Err(error) => {
                self.capture.rebuild_failures = self.capture.rebuild_failures.saturating_add(1);
                self.capture.last_rebuild_error = Some(error.clone());
                self.back_off(now);
                eprintln!(
                    "DEVICE-ENDPOINT direction=input state=rebuild action=reopen ok=0 \
attempt={} backoff-ms={} error={}",
                    self.capture.rebuilds,
                    self.rebuild_backoff_ms,
                    error.replace(char::is_whitespace, "_"),
                );
            }
        }
    }

    /// 失败退避：1 s → 2 s → 4 s … 封顶 30 s（与输出侧看护同口径）。
    fn back_off(&mut self, now: Instant) {
        self.rebuild_backoff_ms = if self.rebuild_backoff_ms == 0 {
            CAPTURE_REBUILD_BACKOFF_BASE_MS
        } else {
            (self.rebuild_backoff_ms * 2).min(CAPTURE_REBUILD_BACKOFF_MAX_MS)
        };
        self.next_rebuild_at = Some(now + Duration::from_millis(self.rebuild_backoff_ms));
    }
}

/// ⭐ **显式静音腿的工厂**（⛔ 不是删掉静音源，而是让"选静音"变成**显式**动作）。
///
/// 用途两条：① 产品在 [`RECORD_SOURCE_ENV`] 取 `silence` 时走它；
/// ② 判据断言"选静音 ⇒ 录到静音"**是可判地保留的既有行为**（⛔ 不是"没人喂"的偶然）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SilenceFactory;

impl SilenceFactory {
    /// 报告行 / 判据用的如实文案。
    pub const LABEL: &'static str = "explicit-silence-source";
}

impl InputSourceFactory for SilenceFactory {
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String> {
        Ok(Box::new(SilenceSource {
            channels: options.channels.max(1),
        }))
    }

    fn label(&self) -> &'static str {
        Self::LABEL
    }
}

/// 选择"显式静音腿"的环境变量名。
pub const RECORD_SOURCE_ENV: &str = "YEBAN_RECORD_SOURCE";

/// ⭐ **把选择值当参数**的纯函数（⇒ 判据可注入，⛔ 不必改环境）。
///
/// ⚠ 只有**字面量** `silence`（两侧空白被裁掉）选静音腿；其它任何值 ⇒ 真设备源
/// （见模块文档：拼错不可能悄悄变成录静音）。
#[must_use]
pub fn input_factory_for(selector: Option<&str>) -> Rc<dyn InputSourceFactory> {
    input_factory_with_selection(selector, None)
}

/// ⭐ 同 [`input_factory_for`]，外加**音频设备选择**（T-FIX-71）：
/// `device_name` 是设置里存过的输入设备名，进真设备工厂；静音腿不带
/// 设备名（它不打开任何设备）。同为纯函数（选择值与设备名都当参数传）。
#[must_use]
pub fn input_factory_with_selection(
    selector: Option<&str>,
    device_name: Option<String>,
) -> Rc<dyn InputSourceFactory> {
    match selector.map(str::trim) {
        Some("silence") => Rc::new(SilenceFactory),
        _ => Rc::new(DeviceInputFactory::with_device_name(device_name)),
    }
}

/// ⭐ 同 [`input_factory_with_selection`]，外加**输入监听交接的抽头**
/// （T-FIX-2005449）：真设备工厂接上抽头，打开／重建输入流时新建监听抽头对
/// 并投递接收端；静音腿不带抽头（它不打开任何设备 ⇒ 没有生产端可接）。
#[must_use]
pub fn input_factory_with_selection_and_tap(
    selector: Option<&str>,
    device_name: Option<String>,
    tap: Arc<InputMonitorTap>,
) -> Rc<dyn InputSourceFactory> {
    match selector.map(str::trim) {
        Some("silence") => Rc::new(SilenceFactory),
        _ => Rc::new(DeviceInputFactory::with_device_name(device_name).with_monitor_tap(tap)),
    }
}

/// ⭐ **产品默认的输入源工厂**：真设备源（`YEBAN_RECORD_SOURCE=silence` ⇒ 显式静音腿）。
///
/// ⭐ T-FIX-71：真设备腿带上设置里存过的输入设备名（没存过 ⇒ 系统默认
/// 输入设备，现行为）。每次调用现读设置 ⇒ 面板里改选后**下一次录音**
/// 就用新设备，不必重启。
#[must_use]
pub fn default_input_factory() -> Rc<dyn InputSourceFactory> {
    let selector = std::env::var(RECORD_SOURCE_ENV).ok();
    let stored = crate::settings::load();
    input_factory_with_selection(selector.as_deref(), stored.audio_input_device)
}

/// ⭐ 同 [`default_input_factory`]，外加**输入监听交接的抽头**
/// （T-FIX-2005449；宿主调，见 [`crate::engine_host::EngineHost::input_monitor_tap`]）。
#[must_use]
pub fn default_input_factory_with_tap(tap: Arc<InputMonitorTap>) -> Rc<dyn InputSourceFactory> {
    let selector = std::env::var(RECORD_SOURCE_ENV).ok();
    let stored = crate::settings::load();
    input_factory_with_selection_and_tap(selector.as_deref(), stored.audio_input_device, tap)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ⭐⭐ **判据（任务单 `#130`）**：设备环的宽度**只**由调用方给的（协商到的）声道数决定，
    /// ⛔ 不是 `RecordOptions::channels`（请求值）。
    ///
    /// 这条判据钉住的是"环宽 = 协商值"这个**唯一**构造点：产品的默认请求值是 **2** 声道，
    /// 而 macOS 内建麦克风协商到 **1** ⇒ 若这里按请求值建环，回调的每帧都会被
    /// `push_frame` 拒收（`frame.len() != channels`），表现为 `拉取 0 帧 / 落盘 0 帧`。
    ///
    /// 反向腿：把 `device_ring` 的第二参数改回 `options.channels` ⇒ 本判据在
    /// `receiver.channels()` 那一行红（实得 2）。
    #[test]
    fn the_device_ring_takes_the_negotiated_channel_count_not_the_requested_one() {
        let options = RecordOptions::default();
        assert_eq!(
            options.channels, 2,
            "前提：`RecordOptions::default().channels == 2`（请求值，⛔ 不是设备值）"
        );
        // 设备协商到 1 声道（macOS 内建麦克风的实测形态）。
        let (mut sender, mut receiver) = device_ring(&options, 1);
        assert_eq!(
            receiver.channels(),
            1,
            "⭐ 环的宽度必须 = **协商到的** 1 声道（⛔ 不是请求的 2）"
        );
        assert_eq!(sender.channels(), 1);

        // 读数：按设备宽度推一整块 ⇒ 整块被接受、整块可取出（⛔ 不是逐帧拒收）。
        let block = [0.25_f32; 8];
        let accepted = yeban_engine::record::push_input_block(&mut sender, &block, 1);
        assert_eq!(accepted, 8, "同宽 ⇒ 8 帧整块进环（实得 {accepted}）");
        let mut frames = Vec::new();
        let drained = receiver.drain_frames(8, |frame| frames.extend_from_slice(frame));
        assert_eq!(drained, 8, "同宽 ⇒ 8 帧整块取出（实得 {drained}）");
        assert_eq!(frames, block, "取出的样本必须逐样本相同");
        assert_eq!(sender.dropped_frames(), 0);
    }

    /// ⭐⭐ **判据（T-FIX-72，输入腿）**：设备率（44100 Hz）的帧进环，源按
    /// **请求率（48000 Hz）**交出 —— 1000 Hz 正弦在两侧的频率必须一致
    /// （音高/速度不变），输出帧数按 48000/44100 放大（差转换窗半窗长以内）。
    ///
    /// 反向腿：把 `next_block` 的转换分支删掉 ⇒ 本判据在帧数（44100 ≠ 约
    /// 48000）与频率（实测约 918 Hz）两处同时红。
    #[test]
    fn device_input_source_converts_device_rate_frames_to_the_requested_rate() {
        let options = RecordOptions::default();
        assert_eq!(options.sample_rate, 48_000, "前提：默认请求率 48000 Hz");
        assert_eq!(options.channels, 2, "前提：默认请求 2 声道");
        let (mut sender, receiver) = device_ring(&options, 2);
        let mut source = DeviceInputSource::new(receiver, ());
        assert!(source.converter().is_none(), "挂转换器之前必须是直通");
        source.attach_converter(yeban_engine::resample::RateConverter::new(
            44_100, 48_000, 2,
        ));
        assert!(source.converter().is_some(), "异率必须挂上转换器");

        // 设备以 44100 Hz 喂 1 秒立体声 1000 Hz 正弦（左右同相）。
        let frames = 44_100usize;
        let mut block = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let phase = 2.0 * core::f64::consts::PI * 1000.0 * i as f64 / 44_100.0;
            let value = (0.8 * phase.sin()) as f32;
            block.push(value);
            block.push(value);
        }
        let accepted = yeban_engine::record::push_input_block(&mut sender, &block, 2);
        assert_eq!(accepted, frames, "整秒设备帧必须全部进环");

        let mut out = vec![0.0f32; 48_000 * 2];
        let got = source.next_block(48_000, &mut out);
        assert!(
            got > 47_900 && got <= 48_000,
            "转换后应排出约 48000 帧（差半窗长以内），实得 {got}"
        );
        // 左声道取 [0.1 s, 实得末尾前 100 帧) 的上行过零 ⇒ 频率。
        let left: Vec<f32> = out[..got * 2].iter().step_by(2).copied().collect();
        let (from, to) = (4_800usize, got - 100);
        let crossings = left[from..to]
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count();
        let estimated = crossings as f64 * 48_000.0 / (to - from) as f64;
        assert!(
            (estimated - 1000.0).abs() <= 10.0,
            "输入腿转换后频率应为 1000 Hz ±1%，实测 {estimated} Hz"
        );
    }

    /// ⭐⭐ **判据（T-FIX-2004536）**：`out` 容量大于 `want` 时，转换路径
    /// 只写 `want` 帧 —— `want` 之后的样本不被改写，返回帧数不超过 `want`。
    ///
    /// 反向腿：把 `next_block_converted` 的切片改回整块 `out` ⇒ 本判据在
    /// `got`（实得 > 100）与哨兵样本两处同时红。
    #[test]
    fn converted_block_never_writes_past_the_requested_frame_count() {
        let options = RecordOptions::default();
        let (mut sender, receiver) = device_ring(&options, 2);
        let mut source = DeviceInputSource::new(receiver, ());
        source.attach_converter(yeban_engine::resample::RateConverter::new(
            44_100, 48_000, 2,
        ));
        // 设备以 44100 Hz 喂 1 秒立体声直流 0.5（稳态后转换器每轮都有输出）。
        let frames = 44_100usize;
        let block = vec![0.5f32; frames * 2];
        let accepted = yeban_engine::record::push_input_block(&mut sender, &block, 2);
        assert_eq!(accepted, frames, "整秒设备帧必须全部进环");

        // 只要 100 帧，但给一个 48000 帧的缓冲，`want` 之后先填哨兵。
        let want = 100usize;
        let mut out = vec![7.5f32; 48_000 * 2];
        let got = source.next_block(want, &mut out);
        assert_eq!(
            got, want,
            "转换路径必须恰好排出请求的 {want} 帧（实得 {got}）"
        );
        assert!(
            out.len() > want * 2 && out[want * 2..].iter().all(|sample| *sample == 7.5),
            "want 之后的样本必须保持哨兵值（写穿请求帧数）"
        );
        // 窗已全为直流的稳态区（第 50 帧起）必须是转换后的直流 0.5。
        assert!(
            want > 50
                && out[50 * 2..want * 2]
                    .iter()
                    .all(|sample| (*sample - 0.5).abs() < 1e-6),
            "want 帧之内的稳态区必须是转换后的直流 0.5"
        );
    }

    /// ⭐⭐ **判据（T-FIX-2004536）**：转换器通道数与设备帧宽不一致 ⇒
    /// 回调响亮报错（panic），⛔ 不静默凑合、不写坏历史。
    ///
    /// 反向腿：删掉回调里的 `assert_eq!` ⇒ 本判据不 panic（`push_frame`
    /// 的 `copy_from_slice` 在 release 下才以通用长度 panic，信息不明）。
    #[test]
    #[should_panic(expected = "设备帧宽 2 与转换器通道数 1 不一致")]
    fn converted_block_rejects_a_channel_count_mismatch_loudly() {
        let options = RecordOptions::default();
        let (mut sender, receiver) = device_ring(&options, 2);
        let mut source = DeviceInputSource::new(receiver, ());
        // 故意挂一个 1 声道的转换器（环与源是 2 声道）。
        source.attach_converter(yeban_engine::resample::RateConverter::new(
            44_100, 48_000, 1,
        ));
        let block = vec![0.5f32; 44_100 * 2];
        let accepted = yeban_engine::record::push_input_block(&mut sender, &block, 2);
        assert_eq!(accepted, 44_100, "整秒设备帧必须全部进环");
        let mut out = vec![0.0f32; 48_000 * 2];
        let _ = source.next_block(100, &mut out);
    }

    // ── T-FIX-2005449：`InputMonitorTap` 的投递／暂存／重试语义（无设备）──

    /// 建一个抽头（判据用）：交接环容量 2、开关开 ＋ 已武装；消费端留给判据读。
    fn tap_with_consumer() -> (
        Arc<InputMonitorTap>,
        yeban_engine::input_monitor::InputMonitorHandoverConsumer,
    ) {
        use yeban_engine::input_monitor::{
            INPUT_MONITOR_HANDOVER_CAPACITY, input_monitor_handover_channel,
        };
        let controls = Arc::new(InputMonitorControls::new());
        controls.set_enabled(true);
        controls.set_armed(true);
        let (producer, consumer) = input_monitor_handover_channel(INPUT_MONITOR_HANDOVER_CAPACITY);
        let tap = InputMonitorTap::new(controls, producer);
        (tap, consumer)
    }

    /// 建一枚接收端令牌（判据用）：生产端直接丢 —— 接收端本身是有效的环消费端，
    /// 投递进交接环后能原样取出来（帧路不走这里）。
    fn receiver_token() -> RecordReceiver {
        let controls = Arc::new(InputMonitorControls::new());
        controls.set_enabled(true);
        controls.set_armed(true);
        let (_producer, receiver) =
            input_monitor_channel(&controls, INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, 2);
        receiver
    }

    /// ⭐⭐ **判据（T-FIX-2005449）**：抽头 `offer` ⇒ 接收端立刻进交接环；
    /// 环满 ⇒ 新的暂存（`pending_count == 1`），⛔ 不丢、⛔ 不 panic；
    /// 消费端腾出位置后 `retry_pending` ⇒ 暂存的那份进去。
    ///
    /// 反向腿：把 `offer` 的暂存分支删掉 ⇒ 本判据在 `pending_count`
    /// （实得 0）处红；把 `retry_pending` 删掉 ⇒ 暂存的那份永远取不出来。
    #[test]
    fn monitor_tap_parks_when_the_handover_ring_is_full_and_retries() {
        let (tap, mut consumer) = tap_with_consumer();
        assert_eq!(tap.pending_count(), 0, "前提：暂存一开始是空的");
        tap.offer(receiver_token());
        tap.offer(receiver_token());
        assert_eq!(tap.pending_count(), 0, "环容量 2，前两份必须直接进去");
        tap.offer(receiver_token());
        assert_eq!(tap.pending_count(), 1, "第三份进不去 ⇒ 必须暂存（⛔ 不丢）");
        // 消费端取走一份 ⇒ 环里腾出一个位置。
        assert!(consumer.take().is_some(), "环里必须有第一份接收端可取");
        tap.retry_pending();
        assert_eq!(tap.pending_count(), 0, "腾出位置后重试 ⇒ 暂存必须被清掉");
        // 三份都在环里（取走一份 + 暂存补进去的一份 + 原来第二份）。
        assert!(consumer.take().is_some(), "环里必须有第二份接收端可取");
        assert!(consumer.take().is_some(), "环里必须有第三份接收端可取");
        assert!(consumer.take().is_none(), "三份都取走后环必须是空的");
    }

    /// ⭐⭐ **判据（T-FIX-2005449）**：`offer` 先重试暂存的那份，再投新的 ——
    /// 顺序是先进先出（暂存的在前、新的在后），⛔ 不是新的插队。
    ///
    /// 反向腿：把 `offer` 开头的重试删掉 ⇒ 本判据在取出的顺序（新的先出来）
    /// 处红。
    #[test]
    fn monitor_tap_offer_retries_the_parked_receiver_before_the_new_one() {
        let (tap, mut consumer) = tap_with_consumer();
        let controls = Arc::new(InputMonitorControls::new());
        controls.set_enabled(true);
        controls.set_armed(true);
        let (mut producer_a, receiver_a) =
            input_monitor_channel(&controls, INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, 2);
        let (mut producer_b, receiver_b) =
            input_monitor_channel(&controls, INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, 2);
        let (mut producer_c, receiver_c) =
            input_monitor_channel(&controls, INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, 2);
        // A、B、C 各喂一帧不同的左声道值（0.1/0.2/0.3）—— 接收端本身没有 id，
        // 喂帧是最直接的身份标记。
        for (producer, value) in [
            (&mut producer_a, 0.1f32),
            (&mut producer_b, 0.2f32),
            (&mut producer_c, 0.3f32),
        ] {
            assert_eq!(
                producer.push(&[value, 0.0], 2),
                1,
                "前提：每份接收端必须喂进一帧身份标记"
            );
        }
        tap.offer(receiver_a);
        tap.offer(receiver_b);
        tap.offer(receiver_c);
        assert_eq!(tap.pending_count(), 1, "前提：C 必须暂存");
        assert!(consumer.take().is_some(), "前提：先取走 A 腾位置");
        // `offer` 一枚新的 D（无标记）：它先重试暂存的 C，再投 D ⇒ D 暂存下来。
        tap.offer(receiver_token());
        assert_eq!(tap.pending_count(), 1, "D 必须暂存（C 已先进环）");
        // 环里现在是 B、C（按先进先出）：取出来读左声道值验证顺序。
        let mut first = consumer.take().expect("环里必须有 B");
        let mut frames = Vec::new();
        first.drain_frames(1, |frame| frames.extend_from_slice(frame));
        assert_eq!(
            frames.first().copied(),
            Some(0.2f32),
            "第二份取出的必须是 B（0.2），⛔ 不是 C 或 D"
        );
        let mut second = consumer.take().expect("环里必须有 C");
        frames.clear();
        second.drain_frames(1, |frame| frames.extend_from_slice(frame));
        assert_eq!(
            frames.first().copied(),
            Some(0.3f32),
            "第三份取出的必须是 C（0.3）—— 暂存的先于新的进环"
        );
        // D 还在暂存里：重试 ⇒ 进环。
        tap.retry_pending();
        assert_eq!(tap.pending_count(), 0, "重试后暂存必须是空的");
        assert!(
            consumer.take().is_some(),
            "环里必须有 D（重试投进去的那份）"
        );
    }

    /// ⭐⭐ **判据（T-FIX-2005449）**：`set_controls` 换掉抽头的开关 Arc
    /// （宿主换代时的跟进动作）—— 之后建的抽头对用新 Arc 的开关值。
    ///
    /// 反向腿：把 `set_controls` 的赋值删掉 ⇒ 本判据在 `controls()` 返回的
    /// 还是旧 Arc（新 Arc 上的 `enabled` 读不到）处红。
    #[test]
    fn monitor_tap_follows_the_host_controls_arc_on_generation_change() {
        let (tap, _consumer) = tap_with_consumer();
        let fresh = Arc::new(InputMonitorControls::new());
        fresh.set_enabled(true);
        fresh.set_armed(false);
        tap.set_controls(Arc::clone(&fresh));
        let current = tap.controls();
        assert!(
            Arc::ptr_eq(&current, &fresh),
            "set_controls 之后抽头必须持有新的 Arc（⛔ 不是旧的那份）"
        );
        assert_eq!(
            current.snapshot(),
            (true, false, 1.0, false),
            "新 Arc 的开关值必须原样可读（开、未武装、增益 1、不丢设备）"
        );
    }
}
