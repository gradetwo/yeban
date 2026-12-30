//! ⭐ **真设备输入源 ＋ 可注入的工厂缝**（`[ARCH-REC-001]` 缺的最后一段：**谁在喂录音链**）。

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
const CAPTURE_STALL_REBUILD_MS: u64 = 800;

/// 零帧期间**端点健康轮询**的间隔（毫秒）。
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
pub struct InputMonitorTap {
    /// 生产端门控读的开关 Arc（宿主换代时更新）。
    controls: Mutex<Arc<InputMonitorControls>>,
    /// 交接生产端 ＋ 暂存的接收端（一把锁管两样：重试与投递是同一段临界区）。
    handover: Mutex<InputMonitorHandoverState>,
    /// 每次 `rebind_handover` 递增，供输入监听定时轮询检出输出流换代并重开采集探针。
    rebind_epoch: std::sync::atomic::AtomicU64,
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
            rebind_epoch: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// 返回交接生产端重绑纪元（每次 `rebind_handover` 单调递增）。
    #[must_use]
    pub fn rebind_epoch(&self) -> u64 {
        self.rebind_epoch.load(std::sync::atomic::Ordering::Acquire)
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

    /// Rebind the handover ring producer to a newly created `EngineRuntime`
    /// while preserving any pending receiver so active monitoring is not lost.
    pub fn rebind_handover(&self, producer: InputMonitorHandoverProducer) {
        let mut state = tap_lock(&self.handover);
        state.producer = producer;
        if let Some(pending) = state.pending.take()
            && let Some(returned) = state.producer.offer_or_return(pending)
        {
            state.pending = Some(returned);
        }
        self.rebind_epoch
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    /// 把一份新接收端投递进交接环。
    pub fn offer(&self, receiver: RecordReceiver) {
        let mut state = tap_lock(&self.handover);
        if let Some(pending) = state.pending.take() {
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
pub trait InputSourceFactory {
    /// 打开一个输入源。
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String>;

    /// ⭐ 这条工厂的**如实**文案（落进 `RecordReport::source`，让"哪条腿"可读）。
    fn label(&self) -> &'static str {
        "input-source-factory(unlabelled)"
    }
}

/// ⭐ **T-FIX-759：输入源的后端健康读取缝**。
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
const fn assert_send<T: Send>() {}
const _: () = assert_send::<InputStreamHandle>();

/// ⭐ **输入设备选择源**（T-FIX-2019364）：每次开流现读当前选择
/// （`None` = 系统默认），⛔ 不在构造期捕获——启动时捕获具名设备会让
/// 「设置 → 音频」改选后下一次录音仍打开旧设备。`Send + Sync` 是因为
/// 面板测试流在后台线程开流。
pub type InputDeviceSelection = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// ⭐ **产品实现：真设备源**（选定的输入设备 ⇒ `f32` 输入流 ⇒ `play()`）。
#[derive(Clone)]
pub struct DeviceInputFactory {
    /// ⭐ 当前输入设备选择源（T-FIX-71 / T-FIX-2019364）：开流那一刻现读。
    selection: InputDeviceSelection,
    /// ⭐ 输入监听交接的抽头（T-FIX-2005449）：宿主在构造期建好、经
    monitor_tap: Option<Arc<InputMonitorTap>>,
}

impl std::fmt::Debug for DeviceInputFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceInputFactory")
            .field("device_name", &self.device_name())
            .field("monitor_tap", &self.monitor_tap)
            .finish()
    }
}

impl Default for DeviceInputFactory {
    fn default() -> Self {
        Self::with_device_name(None)
    }
}

impl DeviceInputFactory {
    /// 带固定设备选择的工厂（T-FIX-71）：面板测试流 / 监听探针每次重开
    /// 都按当刻选择新建，固定捕获即当刻事实。
    #[must_use]
    pub fn with_device_name(device_name: Option<String>) -> Self {
        Self::with_selection(Arc::new(move || device_name.clone()))
    }

    /// 带可更新选择源的工厂（T-FIX-2019364）：判据注入共享格，改选后
    /// 同一工厂的下一次开流即走新设备。
    #[must_use]
    pub fn with_selection(selection: InputDeviceSelection) -> Self {
        Self {
            selection,
            monitor_tap: None,
        }
    }

    /// ⭐ **生产录音工厂**（T-FIX-2019364）：选择源是设置里存过的
    /// `audio_input_device`，每次开流现读——面板改选经
    /// `save_audio_devices_async` 同步更新设置缓存，故下一次录音即按
    /// 新输入生效（手册 ch11 口径），与面板测试流同一来源。
    #[must_use]
    pub fn following_stored_selection() -> Self {
        Self::with_selection(Arc::new(|| crate::settings::load().audio_input_device))
    }

    /// 接上输入监听交接的抽头（T-FIX-2005449；宿主调，见
    #[must_use]
    pub fn with_monitor_tap(mut self, tap: Arc<InputMonitorTap>) -> Self {
        self.monitor_tap = Some(tap);
        self
    }

    /// 建一对监听抽头（生产端 + 接收端）；没接抽头 ⇒ `None`。
    fn monitor_pair(&self, channels: u16) -> Option<(InputMonitorProducer, RecordReceiver)> {
        let tap = self.monitor_tap.as_ref()?;
        let controls = tap.controls();
        Some(input_monitor_channel(
            &controls,
            INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES,
            channels.max(1),
        ))
    }

    /// 本工厂**下一次开流**要用的设备名（现读选择源；`None` = 系统默认）。
    #[must_use]
    pub fn device_name(&self) -> Option<String> {
        (self.selection)()
    }
    /// 报告行 / 判据用的如实文案。
    pub const LABEL: &'static str = "device-input-stream";

    /// 请求引擎的配置（⭐ 与 `RecordOptions` 的映射，唯一处）。
    ///
    /// T-FIX-2017682（审计 258 B2）：录音输入腿与输出腿同口径走已存
    /// 缓冲档位（`audio_buffer_size`），不再硬编码默认块长——此前用户
    /// 在设置/走带栏选的档位只作用于输出腿，录音开流永远 128 帧。
    /// 无已存档位或已存值不在六档内时落回 `DEFAULT_BLOCK_FRAMES`。
    #[must_use]
    pub fn engine_config(options: &RecordOptions) -> EngineConfig {
        Self::engine_config_for(options, options.channels.max(1))
    }

    /// 同上，但**显式**给声道数（`#130`：按**协商到的**声道数请求第二次开流）。
    #[must_use]
    fn engine_config_for(options: &RecordOptions, channels: u16) -> EngineConfig {
        EngineConfig {
            sample_rate: options.sample_rate,
            device_sample_rate: None,
            block_frames: crate::settings::resolve_audio_buffer_frames(
                crate::settings::load().audio_buffer_size,
                DEFAULT_BLOCK_FRAMES as u32,
            ),
            channels: channels.max(1),
            share_mode: ShareMode::default(),
        }
    }
}

/// ⭐⭐ **设备环的唯一建法**（任务单 `#130`）：宽度是**协商到的**声道数，⛔ 不是请求值。
fn device_ring(options: &RecordOptions, channels: u16) -> (RecordSender, RecordReceiver) {
    record_channel(options.capacity_frames.max(1), channels.max(1))
}

/// 开流失败文案里点名的目标设备（T-FIX-2019364：响亮报错须点名设备）。
fn input_device_label(device_name: Option<&str>) -> String {
    match device_name {
        // T-FIX-2019865：入参是选择键，报错只点名显示名部分，不带稳定标识。
        Some(name) => format!(
            "具名输入设备「{}」",
            yeban_engine::device::device_key_name(name)
        ),
        None => "系统默认输入设备".to_owned(),
    }
}

impl InputSourceFactory for DeviceInputFactory {
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String> {
        // T-FIX-2019364：起录这一刻现读选择，一条 take 内固定（重建也用它），
        // 改选只影响下一次录音，⛔ 不中途换设备。
        let device_name = self.device_name();
        let device_label = input_device_label(device_name.as_deref());
        let requested = options.channels.max(1);
        let (sender, receiver) = device_ring(options, requested);
        let (monitor_producer, monitor_receiver) = match self.monitor_pair(requested) {
            Some((producer, receiver)) => (Some(producer), Some(receiver)),
            None => (None, None),
        };
        let handle = open_input_named_monitored(
            &Self::engine_config_for(options, requested),
            sender,
            monitor_producer,
            device_name.as_deref(),
        )
        .map_err(|error| format!("打开{device_label}失败（{error}）"))?;
        let negotiated = *handle.negotiated();
        let (receiver, handle, negotiated, monitor_receiver) = if negotiated.channels.max(1)
            == requested
        {
            (receiver, handle, negotiated, monitor_receiver)
        } else {
            let channels = negotiated.channels.max(1);
            drop(handle);
            drop(monitor_receiver);
            let (sender, receiver) = device_ring(options, channels);
            let (monitor_producer, monitor_receiver) = match self.monitor_pair(channels) {
                Some((producer, receiver)) => (Some(producer), Some(receiver)),
                None => (None, None),
            };
            let handle = open_input_named_monitored(
                &Self::engine_config_for(options, channels),
                sender,
                monitor_producer,
                device_name.as_deref(),
            )
            .map_err(|error| format!("按{device_label}的 {channels} 声道重开失败（{error}）"))?;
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
        handle
            .play()
            .map_err(|error| format!("启动{device_label}的输入流失败（{error}）"))?;
        if let (Some(tap), Some(receiver)) = (self.monitor_tap.as_ref(), monitor_receiver) {
            tap.offer(receiver);
        }
        let probe = handle.endpoint_probe();
        let mut source = DeviceInputSource::new(receiver, handle);
        if let Some(tap) = self.monitor_tap.as_ref() {
            source.attach_monitor_tap(Arc::clone(tap));
        }
        source.attach_converter(yeban_engine::resample::RateConverter::new(
            negotiated.sample_rate,
            options.sample_rate,
            negotiated.channels,
        ));
        let rebuild_options = options.clone();
        let rebuild_device = device_name.clone();
        let rebuild_label = device_label.clone();
        let expected = negotiated;
        let rebuild_tap = self.monitor_tap.clone();
        source.attach_supervisor(
            move || probe.poll(),
            Box::new(
                move |channels: u16| -> Result<(RecordReceiver, InputStreamHandle), String> {
                    let (sender, receiver) = device_ring(&rebuild_options, channels);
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
                    .map_err(|error| format!("重建{rebuild_label}的输入流失败（{error}）"))?;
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
                    handle.play().map_err(|error| {
                        format!("重建后启动{rebuild_label}的输入流失败（{error}）")
                    })?;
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
pub type CaptureProbeFn = Box<dyn FnMut() -> EndpointHealth + Send>;

/// 重建器的闭包形态（T-FIX-538）：按当前声道数重开设备流，交出新的
pub type CaptureRebuildFn<H> = Box<dyn FnMut(u16) -> Result<(RecordReceiver, H), String> + Send>;

/// ⭐ **真设备输入源**：**同时持有**设备环的接收端与已打开的输入流句柄。
pub struct DeviceInputSource<H> {
    /// 设备回调填的那一半的接收端。
    receiver: RecordReceiver,
    /// ⭐ **生命期事实**：这个字段在场 = 流在跑（见类型文档）。
    handle: H,
    /// 声道数（⭐ **恒等于环的声道数**：`new` 从 `receiver.channels()` 取，
    channels: u16,
    /// ⭐ **采样率转换器**（T-FIX-72）：设备率 ≠ 请求率时由工厂在打开后经
    converter: Option<yeban_engine::resample::RateConverter>,
    /// ⭐ **输入监听交接的抽头**（T-FIX-2005449）：工厂在打开后经
    monitor_tap: Option<Arc<InputMonitorTap>>,
    /// ⭐ **端点健康探针**（T-FIX-538）：真设备腿由工厂经
    probe: Option<CaptureProbeFn>,
    /// ⭐ **重建器**（T-FIX-538）：按**当前**声道数重开设备流，交出新的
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
    pub fn attach_monitor_tap(&mut self, tap: Arc<InputMonitorTap>) {
        self.monitor_tap = Some(tap);
    }

    /// ⭐ **装上看护**（T-FIX-538）：端点探针 ＋ 重建器。
    pub fn attach_supervisor<P>(&mut self, probe: P, rebuild: CaptureRebuildFn<H>)
    where
        P: FnMut() -> EndpointHealth + Send + 'static,
    {
        self.probe = Some(Box::new(probe));
        self.rebuild = Some(rebuild);
    }

    /// ⭐ 挂上采样率转换器（T-FIX-72）：由工厂在打开设备、协商落定后调用。
    pub fn attach_converter(&mut self, converter: Option<yeban_engine::resample::RateConverter>) {
        self.converter = converter;
    }

    /// 当前挂着的转换器（控制面/判据读两侧采样率与帧数记账）。
    #[must_use]
    pub const fn converter(&self) -> Option<&yeban_engine::resample::RateConverter> {
        self.converter.as_ref()
    }

    /// ⭐ **转换路径的抽取**（T-FIX-72）：设备环里是**设备率**帧，逐帧喂
    fn next_block_converted(&mut self, want: usize, out: &mut [f32]) -> usize {
        let channels = usize::from(self.channels.max(1));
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
        if let Some(tap) = self.monitor_tap.as_ref() {
            tap.retry_pending();
        }
        self.track_capture(got);
        got
    }

    fn label(&self) -> &'static str {
        DeviceInputFactory::LABEL
    }

    fn capture_health(&self) -> CaptureHealth {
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
        if self.converter.is_some() {
            return self.next_block_converted(want, out);
        }
        let mut written = 0usize;
        let got = self.receiver.drain_frames(want, |frame| {
            let base = written * channels;
            let width = frame.len().min(channels);
            out[base..base + width].copy_from_slice(&frame[..width]);
            written += 1;
        });
        debug_assert_eq!(got, written, "drain_frames 的返回值必须等于回调次数");
        got
    }

    /// ⭐ **捕获看护**（T-FIX-538）：零帧计时 → 门槛到了问端点 → 需要就重建。
    fn track_capture(&mut self, frames: usize) {
        let now = Instant::now();
        if frames > 0 {
            self.stall_since = None;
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
        if self.probe.is_none() {
            return;
        }
        if stalled_ms < CAPTURE_STALL_REBUILD_MS {
            return;
        }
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
        self.rebuild_stream(now, &health, stalled_ms);
    }

    /// 重建捕获流；失败按指数退避重试，**如实记账**（⛔ 不静默停帧）。
    fn rebuild_stream(&mut self, now: Instant, health: &EndpointHealth, stalled_ms: u64) {
        let Some(rebuild) = self.rebuild.as_mut() else {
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
#[must_use]
pub fn input_factory_for(selector: Option<&str>) -> Rc<dyn InputSourceFactory> {
    input_factory_with_selection(selector, None)
}

/// ⭐ 同 [`input_factory_for`]，外加**音频设备选择**（T-FIX-71）：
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
/// T-FIX-2019364：⛔ 不在启动时捕获已存设备名——工厂跟随已存选择，
/// 每次开流现读，改选具名输入后下一次录音即走新设备。
#[must_use]
pub fn default_input_factory() -> Rc<dyn InputSourceFactory> {
    let selector = std::env::var(RECORD_SOURCE_ENV).ok();
    match selector.as_deref().map(str::trim) {
        Some("silence") => Rc::new(SilenceFactory),
        _ => Rc::new(DeviceInputFactory::following_stored_selection()),
    }
}

/// ⭐ 同 [`default_input_factory`]，外加**输入监听交接的抽头**
#[must_use]
pub fn default_input_factory_with_tap(tap: Arc<InputMonitorTap>) -> Rc<dyn InputSourceFactory> {
    let selector = std::env::var(RECORD_SOURCE_ENV).ok();
    match selector.as_deref().map(str::trim) {
        Some("silence") => Rc::new(SilenceFactory),
        _ => Rc::new(DeviceInputFactory::following_stored_selection().with_monitor_tap(tap)),
    }
}

#[cfg(test)]
mod input_monitor_rebind_tests {
    use super::*;
    use yeban_engine::input_monitor::{
        INPUT_MONITOR_HANDOVER_CAPACITY, input_monitor_handover_channel,
    };

    #[test]
    fn rebind_handover_bumps_rebind_epoch() {
        let controls = Arc::new(InputMonitorControls::new());
        let (prod1, _cons1) = input_monitor_handover_channel(INPUT_MONITOR_HANDOVER_CAPACITY);
        let tap = InputMonitorTap::new(controls, prod1);
        assert_eq!(tap.rebind_epoch(), 0);
        let (prod2, _cons2) = input_monitor_handover_channel(INPUT_MONITOR_HANDOVER_CAPACITY);
        tap.rebind_handover(prod2);
        assert_eq!(tap.rebind_epoch(), 1);
    }
}
