//! cpal 声卡宿主、配置协商与 `NullBackend`。[ARCH-TOP-002, ROAD-M2-001, ARCH-PDC-002]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

#[cfg(not(windows))]
use cpal::SupportedStreamConfig;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Device, Host, SampleFormat, StreamConfig, SupportedBufferSize,
    SupportedStreamConfigRange,
};
use thiserror::Error;
use yeban_model::{SampleRate, YebanProjectV1};

use crate::block::DEFAULT_BLOCK_FRAMES;
use crate::input_monitor::InputMonitorProducer;
use crate::record::RecordSender;
use crate::rt::{EngineRuntime, EngineStats};
use crate::rt_priority::{RtPriorityProbe, RtPriorityReport, RtPrioritySpec, RtScheduler};

/// 打开流的超时（cpal 0.18 的 `timeout` 参数）。避免设备被独占时无限等待。
pub const STREAM_OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// 错误回调里保存**首条**后端错误消息的最大字节数。
pub const BACKEND_ERROR_MESSAGE_MAX: usize = 96;

/// cpal `ErrorKind` 的**稳定编号**（0 = 未知/未来新增的变体）。
#[must_use]
pub const fn backend_error_kind_code(kind: cpal::ErrorKind) -> u8 {
    match kind {
        cpal::ErrorKind::DeviceBusy => 1,
        cpal::ErrorKind::DeviceChanged => 2,
        cpal::ErrorKind::DeviceNotAvailable => 3,
        cpal::ErrorKind::HostUnavailable => 4,
        cpal::ErrorKind::InvalidInput => 5,
        cpal::ErrorKind::PermissionDenied => 6,
        cpal::ErrorKind::RealtimeDenied => 7,
        cpal::ErrorKind::ResourceExhausted => 8,
        cpal::ErrorKind::StreamInvalidated => 9,
        cpal::ErrorKind::UnsupportedConfig => 10,
        cpal::ErrorKind::UnsupportedOperation => 11,
        cpal::ErrorKind::Xrun => 12,
        cpal::ErrorKind::BackendError => 13,
        cpal::ErrorKind::Other => 14,
        _ => 0,
    }
}

/// 编号 → 稳定名字（机器可读行里**不带空白**）。
#[must_use]
pub const fn backend_error_kind_name(code: u8) -> &'static str {
    match code {
        1 => "device-busy",
        2 => "device-changed",
        3 => "device-not-available",
        4 => "host-unavailable",
        5 => "invalid-input",
        6 => "permission-denied",
        7 => "realtime-denied",
        8 => "resource-exhausted",
        9 => "stream-invalidated",
        10 => "unsupported-config",
        11 => "unsupported-operation",
        12 => "xrun",
        13 => "backend-error",
        14 => "other",
        _ => "unknown",
    }
}

/// 这个种类编号是否意味着**端点没了 / 流不再有效**（T-FIX-225）。
#[must_use]
pub const fn is_endpoint_loss_kind(code: u8) -> bool {
    matches!(code, 2 | 3 | 9)
}

/// 一条输出流的**端点健康**（控制面按 1 Hz 轮询；T-FIX-225）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndpointHealth {
    /// 流仍挂在打开时那台设备上，且（若是默认设备）系统默认端点也没变。
    Ok,
    /// 打开时用的是**系统默认**设备，而现在默认端点换成了另一台。
    DefaultChanged {
        /// 打开时的默认端点。
        from: String,
        /// 现在的默认端点。
        to: String,
    },
    /// 打开时点名选的那台设备**已经不在**输出设备列表里。
    DeviceGone {
        /// 打开时那台设备的标识。
        id: String,
    },
    /// 流自己报了端点失效（见 [`is_endpoint_loss_kind`]）。
    Invalidated {
        /// 首条失效错误的名（[`backend_error_kind_name`]）。
        kind: &'static str,
    },
    /// 端点的当前状态**读不出来**（host 不可用 / 设备不报 id）。
    Unknown,
}

impl EndpointHealth {
    /// 是否需要重建流才能恢复。
    #[must_use]
    pub const fn needs_rebuild(&self) -> bool {
        matches!(
            self,
            Self::DefaultChanged { .. } | Self::DeviceGone { .. } | Self::Invalidated { .. }
        )
    }

    /// 一行机器可读读数（`DEVICE-ENDPOINT ...`；与 `BACKEND-ERRORS` 同款"无空白值"）。
    #[must_use]
    pub fn machine_line(&self) -> String {
        match self {
            Self::Ok => "DEVICE-ENDPOINT state=ok".to_owned(),
            Self::DefaultChanged { from, to } => format!(
                "DEVICE-ENDPOINT state=default-changed from={} to={}",
                endpoint_token(from),
                endpoint_token(to),
            ),
            Self::DeviceGone { id } => format!(
                "DEVICE-ENDPOINT state=device-gone id={}",
                endpoint_token(id),
            ),
            Self::Invalidated { kind } => {
                format!("DEVICE-ENDPOINT state=invalidated kind={kind}")
            }
            Self::Unknown => "DEVICE-ENDPOINT state=unknown".to_owned(),
        }
    }

    /// 带**方向**的同款机器行（`DEVICE-ENDPOINT direction=input state=...`；T-FIX-538）。
    #[must_use]
    pub fn machine_line_for(&self, direction: &str) -> String {
        let line = self.machine_line();
        let body = line
            .strip_prefix("DEVICE-ENDPOINT ")
            .unwrap_or(line.as_str());
        format!("DEVICE-ENDPOINT direction={direction} {body}")
    }
}

/// 把一段文本压成**不含空白**的日志值，但**保留非 ASCII**（T-FIX-225）。
fn endpoint_token(text: &str) -> String {
    if text.is_empty() {
        return "none".to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        out.push(if ch.is_whitespace() { '_' } else { ch });
    }
    out
}

/// [`OutputStreamHandle::poll_endpoint`] 里**碰 cpal 的那一半**：只在后端线程上执行。
#[must_use]
/// [`OutputStreamHandle::poll_endpoint`] 的本体：只在后端线程上执行。
#[cfg(windows)]
fn poll_endpoint_here(opened_id: Option<&str>, opened_default: bool) -> EndpointHealth {
    wasapi_output::poll_endpoint(opened_id, opened_default)
}

#[cfg(not(windows))]
fn poll_endpoint_here(opened_id: Option<&str>, opened_default: bool) -> EndpointHealth {
    let host = cpal::default_host();
    if opened_default {
        let current = host
            .default_output_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        return classify_endpoint(opened_id, true, current.as_deref(), true, None);
    }

    let present = match opened_id {
        Some(want) => host
            .output_devices()
            .map(|devices| {
                devices
                    .into_iter()
                    .filter_map(|device| device.id().ok())
                    .any(|id| id.to_string() == want)
            })
            .unwrap_or(true),
        None => true,
    };
    classify_endpoint(opened_id, false, None, present, None)
}

/// [`InputStreamHandle::poll_endpoint`] 里**碰后端**的那一半：只在后端线程上执行。
fn poll_input_endpoint_here(opened_id: Option<&str>, opened_default: bool) -> EndpointHealth {
    let host = cpal::default_host();
    if opened_default {
        let current = host
            .default_input_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        return classify_endpoint(opened_id, true, current.as_deref(), true, None);
    }

    let present = match opened_id {
        Some(want) => host
            .input_devices()
            .map(|devices| {
                devices
                    .into_iter()
                    .filter_map(|device| device.id().ok())
                    .any(|id| id.to_string() == want)
            })
            .unwrap_or(true),
        None => true,
    };
    classify_endpoint(opened_id, false, None, present, None)
}

/// 捕获流的端点健康读数（[`InputStreamHandle::poll_endpoint`] 的**唯一实现**）。
#[must_use]
pub fn input_endpoint_health(
    backend_errors: &BackendErrorLog,
    opened_id: Option<&str>,
    opened_default: bool,
) -> EndpointHealth {
    let (lost, lost_kind) = backend_errors.endpoint_losses();
    let lost_kind = (lost > 0 && lost_kind != 0).then_some(lost_kind);
    if lost_kind.is_some() {
        return classify_endpoint(opened_id, opened_default, None, true, lost_kind);
    }
    let opened_id = opened_id.map(str::to_owned);
    backend::dispatch(move || poll_input_endpoint_here(opened_id.as_deref(), opened_default))
        .unwrap_or(EndpointHealth::Unknown)
}

/// 捕获流端点健康的**可分离探针**（T-FIX-538）。
#[derive(Clone, Debug)]
pub struct InputEndpointProbe {
    backend_errors: Arc<BackendErrorLog>,
    opened_id: Option<String>,
    opened_default: bool,
}

impl InputEndpointProbe {
    /// 此刻的端点健康（语义与 [`InputStreamHandle::poll_endpoint`] 完全一致）。
    #[must_use]
    pub fn poll(&self) -> EndpointHealth {
        input_endpoint_health(
            &self.backend_errors,
            self.opened_id.as_deref(),
            self.opened_default,
        )
    }

    /// 打开时那台设备的稳定标识（与 [`InputStreamHandle::device_id`] 同值）。
    #[must_use]
    pub fn device_id(&self) -> Option<&str> {
        self.opened_id.as_deref()
    }

    /// 打开时是不是系统默认输入设备。
    #[must_use]
    pub const fn opened_default(&self) -> bool {
        self.opened_default
    }
}

/// 端点健康的**纯判决**（无 cpal、无系统调用 ⇒ 可在 CI 上逐格覆盖）。
#[must_use]
pub fn classify_endpoint(
    opened_id: Option<&str>,
    opened_default: bool,
    current_default_id: Option<&str>,
    opened_still_present: bool,
    lost_kind: Option<u8>,
) -> EndpointHealth {
    if let Some(kind) = lost_kind.filter(|kind| is_endpoint_loss_kind(*kind)) {
        return EndpointHealth::Invalidated {
            kind: backend_error_kind_name(kind),
        };
    }
    if opened_default {
        return match (opened_id, current_default_id) {
            (Some(from), Some(to)) if from != to => EndpointHealth::DefaultChanged {
                from: from.to_owned(),
                to: to.to_owned(),
            },
            (Some(_), Some(_)) => EndpointHealth::Ok,
            _ => EndpointHealth::Unknown,
        };
    }
    if opened_still_present {
        return EndpointHealth::Ok;
    }
    match opened_id {
        Some(id) => EndpointHealth::DeviceGone { id: id.to_owned() },
        None => EndpointHealth::Unknown,
    }
}

/// 首条后端错误的种类 + 截断后的消息（控制面读，**不在实时路径上**）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackendErrorInfo {
    kind: u8,
    message_len: u8,
    message: [u8; BACKEND_ERROR_MESSAGE_MAX],
}

impl BackendErrorInfo {
    /// 稳定编号（见 [`backend_error_kind_code`]）。
    #[must_use]
    pub const fn kind_code(&self) -> u8 {
        self.kind
    }

    /// 稳定名字（见 [`backend_error_kind_name`]）。
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        backend_error_kind_name(self.kind)
    }

    /// cpal 给的原始消息；没有消息时是空串。截断可能落在 UTF-8 边界外 ⇒ 退回空串。
    #[must_use]
    pub fn message(&self) -> &str {
        std::str::from_utf8(&self.message[..usize::from(self.message_len)]).unwrap_or("")
    }
}

/// 后端错误的两档计数：**运行期** vs **关闭/停止期**。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackendErrorCounts {
    /// 流处于运行阶段时到达的错误回调次数。
    pub runtime: u64,
    /// [`BackendErrorLog::begin_stop`] 之后到达的错误回调次数（暂停/关流阶段）。
    pub stop: u64,
    /// 首条错误的种类与消息（一次都没来时 `None`）。
    pub first: Option<BackendErrorInfo>,
}

impl BackendErrorCounts {
    /// 两档之和 —— 与旧口径的 `backend_errors` **逐位相同**。
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.runtime.saturating_add(self.stop)
    }

    /// 一行**机器可读**的分档读数（`BACKEND-ERRORS direction=... runtime=... ...`）。
    #[must_use]
    pub fn machine_line(&self, direction: &str) -> String {
        let (kind, message) = match self.first {
            Some(info) => (
                info.kind_name(),
                backend_error_message_token(info.message()),
            ),
            None => ("none", "none".to_owned()),
        };
        format!(
            "BACKEND-ERRORS direction={direction} runtime={} stop={} total={} first_kind={kind} \
first_message={message}",
            self.runtime,
            self.stop,
            self.total(),
        )
    }
}

/// 把错误消息压成一个**不含空白**的机器可读 token（空文本 ⇒ `none`）。
fn backend_error_message_token(text: &str) -> String {
    if text.is_empty() {
        return "none".to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        out.push(
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':') {
                char::from(byte)
            } else {
                '_'
            },
        );
    }
    out
}

/// 后端错误回调的**零分配**计数器：只做原子自增；首条错误额外记下种类与消息。
#[derive(Debug)]
pub struct BackendErrorLog {
    runtime: AtomicU64,
    stop: AtomicU64,
    stopping: AtomicBool,
    first_claimed: AtomicBool,
    first_ready: AtomicBool,
    first_kind: AtomicU8,
    first_message_len: AtomicU8,
    first_message: [AtomicU8; BACKEND_ERROR_MESSAGE_MAX],
    /// **端点失效类**错误的次数（`DeviceChanged` / `DeviceNotAvailable` /
    endpoint_lost: AtomicU64,
    /// 上述三类里**首条**的种类编号（`0` = 还没有过）。
    endpoint_lost_kind: AtomicU8,
}

impl Default for BackendErrorLog {
    fn default() -> Self {
        Self {
            runtime: AtomicU64::new(0),
            stop: AtomicU64::new(0),
            stopping: AtomicBool::new(false),
            first_claimed: AtomicBool::new(false),
            first_ready: AtomicBool::new(false),
            first_kind: AtomicU8::new(0),
            first_message_len: AtomicU8::new(0),
            first_message: std::array::from_fn(|_| AtomicU8::new(0)),
            endpoint_lost: AtomicU64::new(0),
            endpoint_lost_kind: AtomicU8::new(0),
        }
    }
}

impl BackendErrorLog {
    /// 空的计数器（运行期阶段）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// **错误回调内**调用：按当前阶段自增，并（仅首条）记下种类与消息。
    pub fn record(&self, error: &cpal::Error) {
        if self.stopping.load(Ordering::Acquire) {
            self.stop.fetch_add(1, Ordering::Relaxed);
        } else {
            self.runtime.fetch_add(1, Ordering::Relaxed);
        }
        let kind = backend_error_kind_code(error.kind());
        if is_endpoint_loss_kind(kind) {
            self.endpoint_lost.fetch_add(1, Ordering::Relaxed);
            let _ = self.endpoint_lost_kind.compare_exchange(
                0,
                kind,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        if self
            .first_claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.first_kind
                .store(backend_error_kind_code(error.kind()), Ordering::Relaxed);
            let bytes = error.message().unwrap_or("").as_bytes();
            let len = bytes.len().min(BACKEND_ERROR_MESSAGE_MAX);
            for (slot, byte) in self.first_message.iter().zip(&bytes[..len]) {
                slot.store(*byte, Ordering::Relaxed);
            }
            self.first_message_len
                .store(u8::try_from(len).unwrap_or(u8::MAX), Ordering::Relaxed);
            self.first_ready.store(true, Ordering::Release);
        }
    }

    /// 从这一时刻起，到达的错误回调计入**关闭/停止期**。
    pub fn begin_stop(&self) {
        self.stopping.store(true, Ordering::Release);
    }

    /// 从这一时刻起，到达的错误回调重新计入**运行期**（`play` 之后用）。
    pub fn begin_run(&self) {
        self.stopping.store(false, Ordering::Release);
    }

    /// **端点失效读数作废**（T-FIX-409）：自研 WASAPI 腿在**同一条流**上原地重建
    pub fn clear_endpoint_loss(&self) {
        self.endpoint_lost_kind.store(0, Ordering::Release);
        self.endpoint_lost.store(0, Ordering::Release);
    }

    /// **端点失效**读数的 `(次数, 首条种类编号)`（T-FIX-225）。
    #[must_use]
    pub fn endpoint_losses(&self) -> (u64, u8) {
        (
            self.endpoint_lost.load(Ordering::Relaxed),
            self.endpoint_lost_kind.load(Ordering::Relaxed),
        )
    }

    /// 控制面读数（暂停/关流之后读才有意义）。
    #[must_use]
    pub fn counts(&self) -> BackendErrorCounts {
        let first = if self.first_ready.load(Ordering::Acquire) {
            let len = usize::from(self.first_message_len.load(Ordering::Relaxed));
            let mut message = [0u8; BACKEND_ERROR_MESSAGE_MAX];
            for (slot, byte) in message.iter_mut().zip(&self.first_message) {
                *slot = byte.load(Ordering::Relaxed);
            }
            Some(BackendErrorInfo {
                kind: self.first_kind.load(Ordering::Relaxed),
                message_len: u8::try_from(len).unwrap_or(u8::MAX),
                message,
            })
        } else {
            None
        };
        BackendErrorCounts {
            runtime: self.runtime.load(Ordering::Relaxed),
            stop: self.stop.load(Ordering::Relaxed),
            first,
        }
    }
}

/// 共享/独占模式偏好。
///
/// 默认值是 [`ShareMode::Shared`]（审计 081 F2）：当前后端没有独占 API，
/// `PreferExclusive` 与 `Shared` 的协商结果一模一样，默认写成「争取独占」只会
/// 让人以为应用在抢独占总线。要独占的调用方必须显式点名，且必然拿到
/// [`DeviceError::ExclusiveModeUnsupported`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShareMode {
    /// 共享模式（OS 混音器参与）。所有平台都支持；引擎配置的默认值。
    #[default]
    Shared,
    /// **尽力而为**地争取独占模式；不支持时静默降级为共享。当前后端无独占 API，等价于共享。
    PreferExclusive,
    /// **要求**独占模式；不支持时返回 [`DeviceError::ExclusiveModeUnsupported`]。
    RequireExclusive,
}

/// 引擎想要的音频配置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineConfig {
    /// **引擎侧采样率** (Hz)：引擎恒按此率渲染（工程率），实时转换的源率恒为它。
    pub sample_rate: u32,
    /// **设备请求率覆盖** (Hz)：`Some` 时协商以它为目标率，转换源率仍是
    /// [`Self::sample_rate`]（工程率）；`None` = 跟随工程率请求。
    pub device_sample_rate: Option<u32>,
    /// 目标每回调帧数（默认 128 = L1 规范块长 [ARCH-DET-001]）。
    pub block_frames: u32,
    /// 目标输出通道数。
    pub channels: u16,
    /// 共享/独占偏好。
    pub share_mode: ShareMode,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            sample_rate: yeban_model::DEFAULT_SAMPLE_RATE_HZ,
            device_sample_rate: None,
            block_frames: DEFAULT_BLOCK_FRAMES as u32,
            channels: 2,
            share_mode: ShareMode::default(),
        }
    }
}

impl EngineConfig {
    /// 从工程的音频配置投影（采样率唯一事实源是 `audio_config.sample_rate`）。
    #[must_use]
    pub fn from_project(project: &YebanProjectV1) -> Self {
        Self {
            sample_rate: project.audio_config.sample_rate.hz(),
            device_sample_rate: None,
            block_frames: project.audio_config.block_size.frames(),
            channels: 2,
            share_mode: ShareMode::default(),
        }
    }

    /// 协商的**目标设备率**：覆盖优先，无覆盖跟随引擎侧（工程）率。
    #[must_use]
    pub const fn requested_device_rate(&self) -> u32 {
        match self.device_sample_rate {
            Some(rate) => rate,
            None => self.sample_rate,
        }
    }
}

/// 协商结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NegotiatedConfig {
    /// 实际通道数。
    pub channels: u16,
    /// 实际采样率 (Hz)：**设备流**真正跑的率（cpal `StreamConfig` 用的就是它）。
    pub sample_rate: u32,
    /// ⭐ **引擎侧采样率** (Hz)：输出腿是引擎的渲染率（工程率），输入腿是
    pub source_rate: u32,
    /// 请求的缓冲帧数（`BufferSize::Fixed` —— 由后端决定是否尊重）。
    pub buffer_size: BufferSize,
    /// 实际采样格式（当前只支持 `f32`）。
    pub sample_format: SampleFormat,
    /// **实际**共享模式：当前实现恒为 [`ShareMode::Shared`]（见模块文档的缺口说明）。
    pub share_mode: ShareMode,
    /// 目标块长是否被后端接受（`false` 表示后端只会用默认缓冲大小，
    pub fixed_block_accepted: bool,
}

impl NegotiatedConfig {
    /// ⭐ 本次打开是否需要**采样率转换**：设备流的率（[`Self::sample_rate`]）
    #[must_use]
    pub const fn resampling(&self) -> bool {
        self.source_rate != self.sample_rate
    }

    /// ⭐ 固定缓冲帧数（T-FIX-2015994，录音后质量摘要的缓冲建议用）：
    /// `BufferSize::Fixed` ⇒ 帧数；`BufferSize::Default`（后端自选）⇒ `None`。
    #[must_use]
    pub fn buffer_frames(&self) -> Option<u32> {
        match self.buffer_size {
            BufferSize::Fixed(frames) => Some(frames),
            BufferSize::Default => None,
        }
    }

    /// ⭐ **名义**单向延迟（毫秒）：固定缓冲帧数 ÷ 设备采样率。
    #[must_use]
    pub fn nominal_latency_ms(&self) -> Option<f64> {
        match self.buffer_size {
            BufferSize::Fixed(frames) if self.sample_rate > 0 => {
                Some(f64::from(frames) * 1_000.0 / f64::from(self.sample_rate))
            }
            _ => None,
        }
    }
}

/// 设备/配置相关错误。**全部是返回值，绝不 panic**。
#[derive(Debug, Error)]
pub enum DeviceError {
    /// 系统上没有默认输出设备（CI 容器、无声卡服务器、设备被拔掉）。
    #[error("no default output device available")]
    NoDefaultOutputDevice,
    /// 没有默认**输入**设备（录音侧）。[A④]
    #[error("no default input device available")]
    NoDefaultInputDevice,

    /// ⭐ 用户**按名指定**的输出设备不在场（T-FIX-71，音频设置线）：
    #[error(
        "the requested output device \"{name}\" is not available; \
         refusing to fall back to the default output device"
    )]
    NamedOutputDeviceUnavailable {
        /// 用户指定的输出设备显示名（原样回显，便于定位）。
        name: String,
    },

    /// ⭐ 用户**按名指定**的输入设备不在场（T-FIX-71）：与输出侧同款裁决，
    #[error(
        "the requested input device \"{name}\" is not available; \
         refusing to fall back to the default input device"
    )]
    NamedInputDeviceUnavailable {
        /// 用户指定的输入设备显示名（原样回显，便于定位）。
        name: String,
    },

    /// 设备没有报告任何输出配置。
    #[error("device reports no supported output configuration")]
    NoSupportedConfigs,
    /// 设备没有报告任何**输入**配置（录音侧）。[A④]
    #[error("device reports no supported input configuration")]
    NoSupportedInputConfigs,

    /// 请求的采样率/通道数在设备能力范围之外。
    #[error(
        "requested config unsupported: want {want_channels}ch @ {want_rate}Hz, device offers {offered}"
    )]
    UnsupportedConfig {
        /// 请求的通道数。
        want_channels: u16,
        /// 请求的采样率。
        want_rate: u32,
        /// 设备能力的可读描述（用于错误信息，不是机器可解析字段）。
        offered: String,
    },

    /// 设备不支持 `f32` 采样格式。
    #[error("device does not support the f32 sample format (negotiated {format:?})")]
    UnsupportedSampleFormat {
        /// 协商到的格式。
        format: SampleFormat,
    },

    /// 设备不支持请求的采样率（T-FIX-59 的响亮拒绝形态）。
    #[error(
        "device does not support the requested sample rate: want {want_rate} Hz, \
         device negotiated {device_rate} Hz; current policy keeps the device rate and \
         converts in realtime (no silence, no wrong pitch). Use a device supporting \
         {want_rate} Hz only if native-rate playback is required"
    )]
    SampleRateMismatch {
        /// 请求的采样率（工程采样率）。
        want_rate: u32,
        /// 设备退回到的标准采样率（实际值）。
        device_rate: u32,
    },

    /// 请求了独占模式，但当前后端未实现独占模式：Windows 输出腿是自研 WASAPI
    /// **共享**流，其余平台走 cpal 的共享流，两侧都在 [`ShareMode`] 层直接拒绝。
    #[error("exclusive (non-shared) mode is not supported by this backend")]
    ExclusiveModeUnsupported,

    /// 后端返回的错误（设备忙、权限不足、配置失效……）。
    #[error("audio backend error: {0}")]
    Backend(#[from] cpal::Error),

    /// ⭐ **建流宿主线程**出了问题（T-FIX-225 返工）。
    #[error("audio stream owner thread failed: {reason}")]
    OwnerThread {
        /// 可读原因（含 HRESULT / panic 现场）。
        reason: String,
    },
}

/// 启动开设备失败的**稳定分类**（T-FIX-2014002，审计 476 F1/F5）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceOpenFailureKind {
    /// 没有默认输出设备，或打开时设备已经不在了。
    Missing,
    /// 后端说设备正被其它程序占用。
    Busy,
    /// 系统拒绝了设备访问（T-FIX-2019438：Windows 麦克风隐私开关关闭时
    /// WASAPI 采集流打开返回 `E_ACCESSDENIED`，cpal 可能映射为
    /// `PermissionDenied`，也可能只在错误文本里留下 HRESULT 特征）。
    PermissionDenied,
    /// 其余失败（调用方按变体另行分流，或走通用文案）。
    Other,
}

/// 错误文本是否带**权限拒绝**特征（T-FIX-2019438）。
///
/// 这是权限类判定的**唯一实现**：结构化种类拿不到时（录音失败只剩
/// 字符串原因、后端把 `E_ACCESSDENIED` 映射成通用 `BackendError`），
/// 调用方都走这里，⛔ 不得各自再写一份特征表。只认两个确切特征——
/// `E_ACCESSDENIED` 名字与 `0x80070005` HRESULT（大小写不敏感）；
/// 普通后端错误文本不命中，⛔ 不误报权限。
#[must_use]
pub fn is_permission_denied_error_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("e_accessdenied") || lower.contains("0x80070005")
}

impl DeviceError {
    /// 这个失败是否为**权限拒绝**（结构化种类或文本特征任一命中）。
    #[must_use]
    pub fn is_permission_denied(&self) -> bool {
        matches!(
            self.open_failure_kind(),
            DeviceOpenFailureKind::PermissionDenied
        )
    }

    /// 启动开设备失败的稳定分类（见 [`DeviceOpenFailureKind`]）。
    #[must_use]
    pub fn open_failure_kind(&self) -> DeviceOpenFailureKind {
        match self {
            DeviceError::NoDefaultOutputDevice => DeviceOpenFailureKind::Missing,
            DeviceError::Backend(error) if error.kind() == cpal::ErrorKind::PermissionDenied => {
                DeviceOpenFailureKind::PermissionDenied
            }
            DeviceError::Backend(error) if error.kind() == cpal::ErrorKind::DeviceBusy => {
                DeviceOpenFailureKind::Busy
            }
            DeviceError::Backend(error) if error.kind() == cpal::ErrorKind::DeviceNotAvailable => {
                DeviceOpenFailureKind::Missing
            }
            // 后端把 E_ACCESSDENIED 映射成通用种类时，文本特征兜底识别；
            // OwnerThread 的 reason 同理（含 HRESULT 现场）。
            DeviceError::Backend(error) if is_permission_denied_error_text(&error.to_string()) => {
                DeviceOpenFailureKind::PermissionDenied
            }
            DeviceError::OwnerThread { reason } if is_permission_denied_error_text(reason) => {
                DeviceOpenFailureKind::PermissionDenied
            }
            _ => DeviceOpenFailureKind::Other,
        }
    }
}

#[cfg(test)]
mod permission_denied_tests {
    use super::*;

    /// T-FIX-2019438：文本特征命中（名字 / HRESULT，大小写不敏感）。
    #[test]
    fn permission_text_features_hit() {
        assert!(is_permission_denied_error_text(
            "audio backend error: IAudioClient::Initialize: E_ACCESSDENIED"
        ));
        assert!(is_permission_denied_error_text(
            "拒绝访问（HRESULT 0x80070005）"
        ));
        assert!(is_permission_denied_error_text("hresult 0X80070005"));
    }

    /// 普通后端错误不误报权限。
    #[test]
    fn ordinary_backend_text_does_not_hit() {
        assert!(!is_permission_denied_error_text(
            "audio backend error: device busy (HRESULT 0x88890008)"
        ));
        assert!(!is_permission_denied_error_text(""));
        assert!(!is_permission_denied_error_text("permission"));
    }

    /// OwnerThread 带 E_ACCESSDENIED 现场时分类为权限拒绝；普通现场不是。
    #[test]
    fn owner_thread_permission_classification() {
        let denied = DeviceError::OwnerThread {
            reason: "IAudioClient::Initialize: E_ACCESSDENIED (0x80070005)".to_owned(),
        };
        assert_eq!(
            denied.open_failure_kind(),
            DeviceOpenFailureKind::PermissionDenied
        );
        assert!(denied.is_permission_denied());
        let ordinary = DeviceError::OwnerThread {
            reason: "IAudioClient::Initialize: x（HRESULT 0x88890008）".to_owned(),
        };
        assert_eq!(ordinary.open_failure_kind(), DeviceOpenFailureKind::Other);
        assert!(!ordinary.is_permission_denied());
    }
}

/// 设备的可枚举信息（**非实时路径**：允许分配字符串）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// 设备显示名（`cpal::Device` 的 `Display`）。
    pub name: String,
    /// 设备稳定标识（`DeviceTrait::id`；失败时为空）。
    pub id: String,
    /// 是否为宿主在该方向的默认设备（按 `id` 比对；`id` 读不到时为 `false`，
    pub is_default: bool,
    /// 默认配置的通道数。
    pub channels: u16,
    /// 默认配置的采样率。
    pub sample_rate: u32,
    /// 默认配置的采样格式。
    pub sample_format: SampleFormat,
    /// 全部受支持配置的可读描述（[`describe`] 的格式：逐范围一行
    pub supported: String,
    /// 默认配置探针失败时的**降级原因**；`None` = 默认配置正常。
    pub degraded: Option<String>,
}

/// 把一台设备的受支持范围收成 [`DeviceInfo::supported`] 的文本。
fn supported_text(ranges: &Result<Vec<SupportedStreamConfigRange>, cpal::Error>) -> String {
    match ranges {
        Ok(ranges) if !ranges.is_empty() => describe(ranges),
        Ok(_) => "none reported".to_owned(),
        Err(error) => format!("unavailable: {error}"),
    }
}

/// 默认配置探针失败时的**显示用** fallback（输入/输出共用同一口径）。
fn fallback_display_config(
    ranges: &[SupportedStreamConfigRange],
) -> Option<(u16, u32, SampleFormat)> {
    let range = ranges.first()?;
    let channels = range.channels().max(1);
    let min_rate = range.min_sample_rate().max(1);
    let max_rate = range.max_sample_rate().max(min_rate);
    let sample_rate = if (min_rate..=max_rate).contains(&48_000) {
        48_000
    } else {
        min_rate
    };
    Some((channels, sample_rate, range.sample_format()))
}

/// 枚举全部输出设备。无声卡时返回空 `Vec`（不是错误）。
pub fn enumerate_output_devices() -> Result<Vec<DeviceInfo>, DeviceError> {
    on_audio_thread(enumerate_output_devices_here)
}

/// ⭐ T-FIX-2005424：当前输出设备支持的标准采样率（见 [`supported_sample_rates`]）。
#[must_use]
pub fn output_device_supported_sample_rates(device_name: Option<&str>) -> Vec<u32> {
    let name = device_name.map(str::to_owned);
    on_audio_thread(move || output_device_supported_sample_rates_here(name.as_deref()))
        .unwrap_or_default()
}

/// [`output_device_supported_sample_rates`] 的本体：只在后端线程上执行。
#[cfg(windows)]
fn output_device_supported_sample_rates_here(
    device_name: Option<&str>,
) -> Result<Vec<u32>, DeviceError> {
    let target = wasapi_output::probe(device_name)?;
    Ok(supported_sample_rates(&target.supported))
}

/// [`output_device_supported_sample_rates`] 的本体：只在后端线程上执行。
#[cfg(not(windows))]
fn output_device_supported_sample_rates_here(
    device_name: Option<&str>,
) -> Result<Vec<u32>, DeviceError> {
    let host = cpal::default_host();
    let device = select_output_device(&host, device_name)?;
    let supported: Vec<SupportedStreamConfigRange> = device.supported_output_configs()?.collect();
    Ok(supported_sample_rates(&supported))
}

/// [`enumerate_output_devices`] 的本体：只在后端线程上执行。
#[cfg(windows)]
fn enumerate_output_devices_here() -> Result<Vec<DeviceInfo>, DeviceError> {
    wasapi_output::enumerate_outputs()
}

#[cfg(not(windows))]
fn enumerate_output_devices_here() -> Result<Vec<DeviceInfo>, DeviceError> {
    let host = cpal::default_host();
    let default_id = host
        .default_output_device()
        .and_then(|device| device.id().map(|id| id.to_string()).ok())
        .unwrap_or_default();
    let mut out = Vec::new();
    for device in host.output_devices()? {
        let id = device.id().map(|id| id.to_string()).unwrap_or_default();
        let is_default = !id.is_empty() && id == default_id;
        let ranges = device
            .supported_output_configs()
            .map(|it| it.collect::<Vec<_>>());
        out.push(output_device_info(
            device.to_string(),
            id,
            is_default,
            ranges,
            device.default_output_config(),
        ));
    }
    Ok(out)
}

/// 枚举全部**输入**设备（录音侧）：与 [`enumerate_output_devices`] 同构同口径，
pub fn enumerate_input_devices() -> Result<Vec<DeviceInfo>, DeviceError> {
    on_audio_thread(enumerate_input_devices_here)
}

/// 把一台设备的枚举结果收成 [`DeviceInfo`]（⭐ T-FIX-1910 / T-FIX-2002226）。
fn device_info_with_fallback(
    direction: &str,
    name: String,
    id: String,
    is_default: bool,
    ranges: Result<Vec<SupportedStreamConfigRange>, cpal::Error>,
    default_config: Result<cpal::SupportedStreamConfig, cpal::Error>,
) -> DeviceInfo {
    let supported = supported_text(&ranges);
    let (channels, sample_rate, sample_format, degraded) = match default_config {
        Ok(config) => (
            config.channels(),
            config.sample_rate(),
            config.sample_format(),
            None,
        ),
        Err(error) => {
            match ranges
                .as_ref()
                .ok()
                .and_then(|ranges| fallback_display_config(ranges.as_slice()))
            {
                Some((channels, sample_rate, sample_format)) => (
                    channels,
                    sample_rate,
                    sample_format,
                    Some(format!(
                        "默认{direction}配置不可读：{error}；已按支持范围降级列出（仅用于显示，打开仍走设备协商）"
                    )),
                ),
                None => (
                    0,
                    0,
                    SampleFormat::F32,
                    Some(format!(
                        "默认{direction}配置不可读：{error}；支持范围也不可读，仅按名称/ID 列出"
                    )),
                ),
            }
        }
    };
    DeviceInfo {
        name,
        id,
        is_default,
        channels,
        sample_rate,
        sample_format,
        supported,
        degraded,
    }
}

#[cfg_attr(windows, allow(dead_code))]
fn input_device_info(
    name: String,
    id: String,
    is_default: bool,
    ranges: Result<Vec<SupportedStreamConfigRange>, cpal::Error>,
    default_config: Result<cpal::SupportedStreamConfig, cpal::Error>,
) -> DeviceInfo {
    device_info_with_fallback("输入", name, id, is_default, ranges, default_config)
}

/// [`enumerate_output_devices`] 的单台取舍（⭐ T-FIX-2002226），与输入腿同一条
#[cfg_attr(windows, allow(dead_code))]
fn output_device_info(
    name: String,
    id: String,
    is_default: bool,
    ranges: Result<Vec<SupportedStreamConfigRange>, cpal::Error>,
    default_config: Result<cpal::SupportedStreamConfig, cpal::Error>,
) -> DeviceInfo {
    device_info_with_fallback("输出", name, id, is_default, ranges, default_config)
}

/// [`enumerate_input_devices`] 的本体：只在后端线程上执行（Windows 走自研 WASAPI 枚举器）。
#[cfg(windows)]
fn enumerate_input_devices_here() -> Result<Vec<DeviceInfo>, DeviceError> {
    wasapi_output::enumerate_inputs()
}

/// [`enumerate_input_devices`] 的本体：只在后端线程上执行（非 Windows 的 cpal 腿）。
#[cfg(not(windows))]
fn enumerate_input_devices_here() -> Result<Vec<DeviceInfo>, DeviceError> {
    let host = cpal::default_host();
    let default_id = host
        .default_input_device()
        .and_then(|device| device.id().map(|id| id.to_string()).ok())
        .unwrap_or_default();
    let mut out = Vec::new();
    for device in host.input_devices()? {
        let id = device.id().map(|id| id.to_string()).unwrap_or_default();
        let is_default = !id.is_empty() && id == default_id;
        let ranges = device
            .supported_input_configs()
            .map(|it| it.collect::<Vec<_>>());
        out.push(input_device_info(
            device.to_string(),
            id,
            is_default,
            ranges,
            device.default_input_config(),
        ));
    }
    Ok(out)
}

/// ⭐ **设备选择键的分隔符**（T-FIX-2019865）：复合键 = 显示名 + 本字符 + 稳定标识。
/// 选它是因为设备显示名里不会出现控制字符，键的显示名部分仍可读、错误文案可直接点名。
pub const DEVICE_KEY_SEPARATOR: char = '\u{1f}';

/// ⭐ **设备选择键的唯一拼法**（T-FIX-2019865）：持久化与选择共用这一个定义。
/// 稳定标识读不到（空）时退化为纯显示名键——那正是旧版 settings.json 里存的
/// legacy 键形态，旧值因此无需迁移脚本即可继续解析（按名匹配，见
/// [`pick_device_index`]）；面板枚举到唯一同名且带标识时把 legacy 键升级落盘。
#[must_use]
pub fn device_selection_key(name: &str, id: &str) -> String {
    if id.is_empty() {
        name.to_owned()
    } else {
        format!("{name}{DEVICE_KEY_SEPARATOR}{id}")
    }
}

/// 选择键的**显示名部分**（legacy 纯名键即其本身）：一切给人看的文案只许用它，
/// 绝不把稳定标识打到界面/日志里冒充设备名。
#[must_use]
pub fn device_key_name(key: &str) -> &str {
    match key.split_once(DEVICE_KEY_SEPARATOR) {
        Some((name, _)) => name,
        None => key,
    }
}

/// 选择键的**稳定标识部分**；legacy 纯名键为 `None`。
#[must_use]
pub fn device_key_id(key: &str) -> Option<&str> {
    key.split_once(DEVICE_KEY_SEPARATOR)
        .map(|(_, id)| id)
        .filter(|id| !id.is_empty())
}

/// ⭐ **选设备的纯决策**（T-FIX-71 / T-FIX-2019865）：在已枚举到的
/// `(显示名, 稳定标识)` 清单里按选择键找目标。
///
/// - 键带稳定标识 ⇒ **只按标识精确匹配**：同名的另一台端点在场也不顶替，
///   目标不在场返回 `None`，调用方具名报错，绝不静默改用同名设备或默认设备。
/// - legacy 纯名键（旧 settings.json）⇒ 首个同名命中，与旧行为一致，等待
///   面板枚举时升级为复合键。
#[must_use]
pub fn pick_device_index(devices: &[(String, String)], want_key: &str) -> Option<usize> {
    match device_key_id(want_key) {
        Some(want_id) => devices.iter().position(|(_, id)| id == want_id),
        None => devices
            .iter()
            .position(|(name, _)| name == device_key_name(want_key)),
    }
}

#[cfg(test)]
mod device_key_tests {
    use super::*;

    fn listed() -> Vec<(String, String)> {
        vec![
            ("Speakers".to_owned(), "wasapi:{aaa}".to_owned()),
            ("Speakers".to_owned(), "wasapi:{bbb}".to_owned()),
            ("Headphones".to_owned(), String::new()),
        ]
    }

    /// T-FIX-2019865：复合键往返——名称/id 两部分可拆，空 id 退化纯名 legacy 键。
    #[test]
    fn selection_key_round_trips_and_empty_id_is_legacy() {
        let key = device_selection_key("Speakers", "wasapi:{bbb}");
        assert_eq!(device_key_name(&key), "Speakers");
        assert_eq!(device_key_id(&key), Some("wasapi:{bbb}"));
        let legacy = device_selection_key("Speakers", "");
        assert_eq!(legacy, "Speakers");
        assert_eq!(device_key_name(&legacy), "Speakers");
        assert_eq!(device_key_id(&legacy), None);
    }

    /// T-FIX-2019865：同名两端点靠 id 区分，选第二个必须落第二个（旧按名恒落首个）。
    #[test]
    fn same_name_endpoints_are_picked_by_id() {
        let devices = listed();
        let second = device_selection_key("Speakers", "wasapi:{bbb}");
        assert_eq!(pick_device_index(&devices, &second), Some(1));
        let first = device_selection_key("Speakers", "wasapi:{aaa}");
        assert_eq!(pick_device_index(&devices, &first), Some(0));
    }

    /// T-FIX-2019865：所选端点不在场 ⇒ None（调用方具名报错），同名另一台不顶替；
    /// 这条钉住「不在场响亮报错、不静默改用同名/默认设备」的决策点。
    #[test]
    fn absent_endpoint_is_none_even_when_same_name_present() {
        let devices = listed();
        let gone = device_selection_key("Speakers", "wasapi:{gone}");
        assert_eq!(pick_device_index(&devices, &gone), None);
        assert_eq!(pick_device_index(&[], &gone), None);
    }

    /// T-FIX-2019865：旧 settings.json 纯名值（legacy 键）仍按名解析，首个同名命中；
    /// 名称不在场同样 None。
    #[test]
    fn legacy_name_key_still_resolves_by_name() {
        let devices = listed();
        assert_eq!(pick_device_index(&devices, "Speakers"), Some(0));
        assert_eq!(pick_device_index(&devices, "Headphones"), Some(2));
        assert_eq!(pick_device_index(&devices, "Missing"), None);
    }
}

/// 按名（或默认）取一台**输出**设备（T-FIX-71 的选择点，输出侧唯一实现）。
#[cfg(not(windows))]
fn select_output_device(host: &Host, want_name: Option<&str>) -> Result<Device, DeviceError> {
    let want = some_or_return!(
        want_name,
        host.default_output_device()
            .ok_or(DeviceError::NoDefaultOutputDevice)
    );
    let devices: Vec<Device> = host.output_devices()?.collect();
    let listed: Vec<(String, String)> = devices
        .iter()
        .map(|device| {
            (
                device.to_string(),
                device.id().map(|id| id.to_string()).unwrap_or_default(),
            )
        })
        .collect();
    let picked = pick_device_index(&listed, want).and_then(|index| devices.into_iter().nth(index));
    if let Some(device) = picked {
        return Ok(device);
    }
    Err(DeviceError::NamedOutputDeviceUnavailable {
        name: device_key_name(want).to_owned(),
    })
}

/// 按名（或默认）取一台**输入**设备：与 [`select_output_device`] 同构同口径，
fn select_input_device(host: &Host, want_name: Option<&str>) -> Result<Device, DeviceError> {
    let want = some_or_return!(
        want_name,
        host.default_input_device()
            .ok_or(DeviceError::NoDefaultInputDevice)
    );
    let devices: Vec<Device> = host.input_devices()?.collect();
    let listed: Vec<(String, String)> = devices
        .iter()
        .map(|device| {
            (
                device.to_string(),
                device.id().map(|id| id.to_string()).unwrap_or_default(),
            )
        })
        .collect();
    let picked = pick_device_index(&listed, want).and_then(|index| devices.into_iter().nth(index));
    if let Some(device) = picked {
        return Ok(device);
    }
    Err(DeviceError::NamedInputDeviceUnavailable {
        name: device_key_name(want).to_owned(),
    })
}

/// ⭐ **输入侧的格式协商**（[A④]）：**纯函数**，⛔ 不触碰真实设备 ⇒ CI/本机均可单测。
pub fn negotiate_input(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
) -> Result<NegotiatedConfig, DeviceError> {
    if supported.is_empty() {
        return Err(DeviceError::NoSupportedInputConfigs);
    }
    negotiate_traced_inner(supported, want, true).0
}

/// [`negotiate_input`] 的 trace 版：与它**同一条实现**，多收一份逐步记录
pub fn negotiate_input_traced(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
) -> (Result<NegotiatedConfig, DeviceError>, Vec<String>) {
    if supported.is_empty() {
        return (
            Err(DeviceError::NoSupportedInputConfigs),
            vec![
                "negotiate-input: no supported input configs reported -> NoSupportedInputConfigs"
                    .to_owned(),
            ],
        );
    }
    negotiate_traced_inner(supported, want, true)
}

/// 设备能力与请求的协商（**纯函数**，不触碰真实设备 ⇒ CI 上可单测）。
pub fn negotiate(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
) -> Result<NegotiatedConfig, DeviceError> {
    negotiate_traced(supported, want).0
}

/// [`negotiate`] 的 trace 版（T-FIX-70，调试输出的数据源）：与它**同一条
pub fn negotiate_traced(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
) -> (Result<NegotiatedConfig, DeviceError>, Vec<String>) {
    negotiate_traced_inner(supported, want, false)
}

/// [`negotiate_traced`] 的方向核：输入腿接受非 `f32` 格式（回调里转 `f32`，
/// T-FIX-2019920 F1——只报 i16 的麦克风此前直接 `UnsupportedSampleFormat`），
/// 输出腿仍只认 `f32`（建流恒 `build_output_stream::<f32>`）。
fn negotiate_traced_inner(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
    allow_non_f32: bool,
) -> (Result<NegotiatedConfig, DeviceError>, Vec<String>) {
    let mut trace = Vec::new();
    let result = negotiate_inner(supported, want, allow_non_f32, &mut trace);
    match &result {
        Ok(got) => trace.push(format!(
            "negotiate: result {} Hz / {} ch, buffer {:?}, fixed_block_accepted={}",
            got.sample_rate, got.channels, got.buffer_size, got.fixed_block_accepted
        )),
        Err(error) => trace.push(format!("negotiate: failed: {error}")),
    }
    (result, trace)
}

/// ⭐ T-FIX-2005424：设备支持的标准采样率（**纯函数**，不触碰真实设备 ⇒ CI 可单测）。
#[must_use]
pub fn supported_sample_rates(supported: &[SupportedStreamConfigRange]) -> Vec<u32> {
    SampleRate::ALL
        .iter()
        .map(|rate| rate.hz())
        .filter(|rate| {
            supported.iter().any(|range| {
                range.sample_format() == SampleFormat::F32 && range.contains_rate(*rate)
            })
        })
        .collect()
}

/// 样本格式的协商优先序（小者优先）：`f32` 免转换，其次宽整数、窄整数、浮点 64。
fn sample_format_rank(format: SampleFormat) -> u8 {
    match format {
        SampleFormat::F32 => 0,
        SampleFormat::I32 => 1,
        SampleFormat::I24 => 2,
        SampleFormat::I16 => 3,
        SampleFormat::U32 => 4,
        SampleFormat::U24 => 5,
        SampleFormat::U16 => 6,
        SampleFormat::I8 => 7,
        SampleFormat::U8 => 8,
        SampleFormat::F64 => 9,
        _ => 10,
    }
}

/// [`negotiate`] 的实现本体；`trace` 逐行记录每一步（见 [`negotiate_traced`]）。
fn negotiate_inner(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
    allow_non_f32: bool,
    trace: &mut Vec<String>,
) -> Result<NegotiatedConfig, DeviceError> {
    // 协商目标是设备请求率（覆盖优先）；转换源率恒为引擎侧工程率，
    // 由 finish 取引擎侧率，两者不得混同（T-FIX-2019892）。
    let target_rate = want.requested_device_rate();
    trace.push(format!(
        "negotiate: want {} ch @ {} Hz, block {} frames, share {:?}; offered: {}",
        want.channels,
        target_rate,
        want.block_frames,
        want.share_mode,
        if supported.is_empty() {
            "none".to_owned()
        } else {
            describe(supported)
        },
    ));
    if want.share_mode == ShareMode::RequireExclusive {
        trace.push(
            "negotiate: exclusive mode requested -> refused (this backend does not implement \
             exclusive mode)"
                .to_owned(),
        );
        return Err(DeviceError::ExclusiveModeUnsupported);
    }
    if supported.is_empty() {
        trace.push("negotiate: no supported configs -> NoSupportedConfigs".to_owned());
        return Err(DeviceError::NoSupportedConfigs);
    }

    let offered = describe(supported);
    let mut ranges: Vec<&SupportedStreamConfigRange> = supported
        .iter()
        .filter(|range| allow_non_f32 || range.sample_format() == SampleFormat::F32)
        .collect();
    if ranges.is_empty() {
        trace.push(format!(
            "negotiate: no f32 range (first reported format {:?}) -> UnsupportedSampleFormat",
            supported[0].sample_format()
        ));
        return Err(DeviceError::UnsupportedSampleFormat {
            format: supported[0].sample_format(),
        });
    }
    // 同一步内按格式优先序取（稳定排序保持设备报告序为次序）。
    ranges.sort_by_key(|range| sample_format_rank(range.sample_format()));
    trace.push(format!(
        "negotiate: {} of {} ranges usable (allow_non_f32={allow_non_f32})",
        ranges.len(),
        supported.len()
    ));

    for range in &ranges {
        if range.channels() == want.channels && range.contains_rate(target_rate) {
            trace.push(format!(
                "negotiate: step 1 (exact rate + channels) matched {} ch {}-{} Hz",
                range.channels(),
                range.min_sample_rate(),
                range.max_sample_rate()
            ));
            return Ok(finish(range, want, target_rate));
        }
    }
    trace.push("negotiate: step 1 (exact rate + channels) -> no match".to_owned());
    for range in &ranges {
        if range.contains_rate(target_rate) {
            trace.push(format!(
                "negotiate: step 2 (rate matches, channels differ) matched {} ch {}-{} Hz",
                range.channels(),
                range.min_sample_rate(),
                range.max_sample_rate()
            ));
            return Ok(finish(range, want, target_rate));
        }
    }
    trace.push("negotiate: step 2 (rate matches, channels differ) -> no match".to_owned());
    for same_channels in [true, false] {
        for range in &ranges {
            if same_channels && range.channels() != want.channels {
                continue;
            }
            if let Some(config) = range.try_with_standard_sample_rate() {
                trace.push(format!(
                    "negotiate: step 3 (device rate differs) matched {} ch at {} Hz -> resampling from wanted {} Hz",
                    range.channels(),
                    config.sample_rate(),
                    target_rate
                ));
                return Ok(finish(range, want, config.sample_rate()));
            }
        }
    }
    trace.push(
        "negotiate: step 3 (standard-rate fallback) -> no standard rate available".to_owned(),
    );
    Err(DeviceError::UnsupportedConfig {
        want_channels: want.channels,
        want_rate: target_rate,
        offered,
    })
}

/// 对**默认输出设备**做一次只协商、不建流的 trace（T-FIX-70，调试输出在
#[must_use]
pub fn trace_output_negotiation(want: &EngineConfig) -> Vec<String> {
    let want = *want;
    backend::dispatch(move || trace_output_negotiation_here(&want))
        .unwrap_or_else(|| vec!["trace-output: 音频后端线程不在，无法读设备能力".to_owned()])
}

/// [`trace_output_negotiation`] 的本体：只在后端线程上执行。
#[cfg(windows)]
#[must_use]
fn trace_output_negotiation_here(want: &EngineConfig) -> Vec<String> {
    wasapi_output::trace_output(want)
}

#[cfg(not(windows))]
#[must_use]
fn trace_output_negotiation_here(want: &EngineConfig) -> Vec<String> {
    let host = cpal::default_host();
    let mut lines = vec![format!("trace-output: host {:?}", host.id())];
    let Some(device) = host.default_output_device() else {
        lines.push("trace-output: no default output device -> NoDefaultOutputDevice".to_owned());
        return lines;
    };
    lines.push(format!("trace-output: device {device}"));
    match device.supported_output_configs() {
        Ok(ranges) => {
            let supported: Vec<SupportedStreamConfigRange> = ranges.collect();
            let (_, trace) = negotiate_traced(&supported, want);
            lines.extend(trace);
        }
        Err(error) => lines.push(format!(
            "trace-output: supported configs unreadable: {error}"
        )),
    }
    lines
}

/// [`trace_output_negotiation`] 的输入侧同构版（默认**输入**设备 +
#[must_use]
pub fn trace_input_negotiation(want: &EngineConfig) -> Vec<String> {
    let want = *want;
    backend::dispatch(move || trace_input_negotiation_here(&want))
        .unwrap_or_else(|| vec!["trace-input: 音频后端线程不在，无法读设备能力".to_owned()])
}

/// [`trace_input_negotiation`] 的本体：只在后端线程上执行。
#[must_use]
fn trace_input_negotiation_here(want: &EngineConfig) -> Vec<String> {
    let host = cpal::default_host();
    let mut lines = vec![format!("trace-input: host {:?}", host.id())];
    let Some(device) = host.default_input_device() else {
        lines.push("trace-input: no default input device -> NoDefaultInputDevice".to_owned());
        return lines;
    };
    lines.push(format!("trace-input: device {device}"));
    match device.supported_input_configs() {
        Ok(ranges) => {
            let supported: Vec<SupportedStreamConfigRange> = ranges.collect();
            let (_, trace) = negotiate_input_traced(&supported, want);
            lines.extend(trace);
        }
        Err(error) => lines.push(format!(
            "trace-input: supported configs unreadable: {error}"
        )),
    }
    lines
}

fn finish(
    range: &SupportedStreamConfigRange,
    want: &EngineConfig,
    sample_rate: u32,
) -> NegotiatedConfig {
    let fixed_block_accepted = match range.buffer_size() {
        SupportedBufferSize::Range { min, max } => (*min..=*max).contains(&want.block_frames),
        SupportedBufferSize::Unknown => false,
    };
    NegotiatedConfig {
        channels: range.channels(),
        sample_rate,
        source_rate: want.sample_rate,
        buffer_size: if fixed_block_accepted {
            BufferSize::Fixed(want.block_frames)
        } else {
            BufferSize::Default
        },
        sample_format: range.sample_format(),
        share_mode: ShareMode::Shared,
        fixed_block_accepted,
    }
}

fn describe(supported: &[SupportedStreamConfigRange]) -> String {
    let mut text = String::new();
    for range in supported {
        if !text.is_empty() {
            text.push_str("; ");
        }
        let buffer = match range.buffer_size() {
            SupportedBufferSize::Range { min, max } => format!("{min}..={max}"),
            SupportedBufferSize::Unknown => "unknown".to_owned(),
        };
        let channels = range.channels();
        let min_rate = range.min_sample_rate();
        let max_rate = range.max_sample_rate();
        let sample_format = range.sample_format();
        text.push_str(&format!(
            "{channels}ch {min_rate}-{max_rate}Hz {sample_format:?} buffer {buffer}"
        ));
    }
    text
}

/// **自研 WASAPI 输出腿**（T-FIX-409，T-FIX-225/251 链的裁决 A）。
#[cfg(windows)]
mod wasapi_output;

/// 建流线程的 **COM 公寓**（Windows）。
#[cfg(windows)]
mod apartment {
    use core::ffi::c_void;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }

    /// `COINIT_MULTITHREADED`。
    const COINIT_MULTITHREADED: u32 = 0x0;
    /// `S_OK`：本次调用把这间公寓建起来了。
    const S_OK: i32 = 0;
    /// `S_FALSE`：这条线程已经是 MTA（引用计数 +1，仍要配一次 `CoUninitialize`）。
    const S_FALSE: i32 = 1;
    /// `0x80010106`：线程的公寓已经被别人定成另一种模式，**改不回来**。
    const RPC_E_CHANGED_MODE: i32 = -2_147_417_850;

    /// 线程公寓的 RAII 守卫：`Drop` 时按引用计数退还一次 `CoInitializeEx`。
    pub(super) struct Apartment {
        /// `S_OK` / `S_FALSE` 都要配一次 `CoUninitialize`；失败时**不能**退。
        initialized: bool,
    }

    impl Apartment {
        /// 把**当前线程**的公寓定成 MTA。
        pub(super) fn bind() -> Result<Self, String> {
            // SAFETY: `CoInitializeEx` 的第一个参数按文档必须为 null；
            // `COINIT_MULTITHREADED` 是合法公寓标志；本调用只影响当前线程。
            let hr = unsafe { CoInitializeEx(core::ptr::null(), COINIT_MULTITHREADED) };
            match hr {
                S_OK | S_FALSE => Ok(Self { initialized: true }),
                RPC_E_CHANGED_MODE => Err(
                    "音频建流线程的 COM 公寓已被定成 STA（RPC_E_CHANGED_MODE 0x80010106）"
                        .to_owned(),
                ),
                other => Err(format!(
                    "音频建流线程初始化 COM 失败：HRESULT 0x{:08X}",
                    other as u32
                )),
            }
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.initialized {
                // SAFETY: 与上面成功的那次 `CoInitializeEx` 成对调用。
                unsafe { CoUninitialize() };
            }
        }
    }

    /// 判据用的公寓读数 / 反向初始化（**不导给生产代码**）。
    #[cfg(test)]
    mod tests {
        use super::*;

        #[link(name = "ole32")]
        unsafe extern "system" {
            fn CoGetApartmentType(apartment_type: *mut i32, apartment_qualifier: *mut i32) -> i32;
        }

        /// `APTTYPE_MTA`（`APTTYPE` 枚举）。
        const APTTYPE_MTA: i32 = 1;
        /// `APTTYPE_STA`。
        const APTTYPE_STA: i32 = 0;
        /// `APTTYPE_MAINSTA`：进程里的第一条 STA 会被报成"主 STA"而不是 `APTTYPE_STA`
        const APTTYPE_MAINSTA: i32 = 3;
        /// `COINIT_APARTMENTTHREADED`。
        const COINIT_APARTMENTTHREADED: u32 = 0x2;

        /// 当前线程的公寓类型；`None` = 这条线程还没初始化 COM。
        fn apartment_type() -> Option<i32> {
            let mut kind = -1;
            let mut qualifier = -1;
            // SAFETY: 两个出参都是栈上有效地址，函数只写它们。
            let hr = unsafe { CoGetApartmentType(&mut kind, &mut qualifier) };
            (hr == S_OK).then_some(kind)
        }

        /// **判据 1**：`bind()` 之后这条线程真的在 MTA 里。
        #[test]
        fn bind_puts_the_thread_into_the_mta() {
            assert_eq!(apartment_type(), None, "新线程在 bind 之前不该有公寓");
            let guard = Apartment::bind().expect("MTA 必须能建起来");
            assert_eq!(
                apartment_type(),
                Some(APTTYPE_MTA),
                "bind() 之后这条线程必须是 MTA —— 否则 cpal 会把它定成 STA，\
                 重建输出流就会踩 RPC_E_CHANGED_MODE"
            );
            drop(guard);
            assert_eq!(apartment_type(), None, "守卫 Drop 之后公寓必须退掉");
        }

        /// **判据 2**：线程已经是 STA 时 `bind()` **响亮报错**，⛔ 不静默返回。
        #[test]
        fn bind_reports_an_already_sta_thread() {
            // 先手把公寓定成 STA：`bind()` 随后必须失败（MTA 改不回来）。
            // SAFETY: 与末尾的 `CoUninitialize` 成对；只影响当前测试线程。
            let hr = unsafe { CoInitializeEx(core::ptr::null(), COINIT_APARTMENTTHREADED) };
            assert!(hr >= 0, "先手初始化 STA 失败：0x{:08X}", hr as u32);
            assert!(
                matches!(apartment_type(), Some(APTTYPE_STA | APTTYPE_MAINSTA)),
                "先手初始化之后这条线程该是单线程公寓，实际：{:?}",
                apartment_type()
            );
            let error = match Apartment::bind() {
                Err(error) => error,
                Ok(_) => panic!("STA 线程上不许静默成功"),
            };
            assert!(
                error.contains("RPC_E_CHANGED_MODE"),
                "原因必须点名 RPC_E_CHANGED_MODE，实际：{error}"
            );
            // SAFETY: 与上面那次 `CoInitializeEx` 成对（失败的 `bind` 不退引用计数）。
            unsafe { CoUninitialize() };
        }
    }
}

/// 非 Windows 平台没有 COM 公寓这回事 —— 空守卫，调用方代码零分支。
#[cfg(not(windows))]
mod apartment {
    /// 空守卫（无 Drop 语义）。
    pub(super) struct Apartment;

    impl Apartment {
        /// 非 Windows：恒成功。
        pub(super) fn bind() -> Result<Self, String> {
            Ok(Self)
        }
    }
}

/// ⭐ **进程唯一的音频后端线程**：所有 cpal 调用都落在这条线程上。
mod backend {
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};

    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;

    use super::{BackendErrorLog, StreamCommand, apartment};

    /// 交给后端线程做的一件事。回执由闭包自己捕获的通道送回。
    type Job = Box<dyn FnOnce() + Send + 'static>;

    /// 一条活得比建流调用更久的流：**只能**在后端线程上析构。
    struct Session {
        stream: super::Hosted,
        commands: Receiver<StreamCommand>,
        errors: Arc<BackendErrorLog>,
    }

    type Sessions = Arc<Mutex<Vec<Session>>>;

    static JOBS: OnceLock<Sender<Job>> = OnceLock::new();
    static SESSIONS: OnceLock<Sessions> = OnceLock::new();

    thread_local! {
        /// 本线程就是后端线程（`dispatch` 据此避免自己给自己发活、死等）。
        static ON_BACKEND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// 轮询间隔：启流/停流回执与"句柄被丢"的延迟上限。
    const TICK: Duration = Duration::from_millis(2);

    /// 在**后端线程**上跑 `work` 并等结果。
    pub(super) fn dispatch<T, F>(work: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        if ON_BACKEND.with(std::cell::Cell::get) {
            return Some(work());
        }
        let jobs = JOBS.get_or_init(spawn);
        let (reply_tx, reply_rx) = mpsc::channel();
        jobs.send(Box::new(move || {
            let _ = reply_tx.send(work());
        }))
        .ok()?;
        reply_rx.recv().ok()
    }

    /// 把一条已建好的流登记进后端线程（**只许**在后端线程上调用）。
    pub(super) fn register_session(
        stream: super::Hosted,
        commands: Receiver<StreamCommand>,
        errors: Arc<BackendErrorLog>,
    ) {
        if let Some(sessions) = SESSIONS.get() {
            lock(sessions).push(Session {
                stream,
                commands,
                errors,
            });
        }
    }

    /// 起线程（惰性、只起一次）。线程起不来时返回的发送端连着一个已经断开的通道，
    fn spawn() -> Sender<Job> {
        let sessions: Sessions = Arc::new(Mutex::new(Vec::new()));
        let _ = SESSIONS.set(Arc::clone(&sessions));
        let (tx, rx) = mpsc::channel::<Job>();
        let _ = std::thread::Builder::new()
            .name("yeban-audio-backend".to_owned())
            .spawn(move || run(rx, &sessions));
        tx
    }

    /// 后端线程主循环：先把公寓定成 MTA，再"服务流命令 → 取一件新活"轮转。
    fn run(jobs: Receiver<Job>, sessions: &Sessions) {
        let _apartment = ok_or_return!(apartment::Apartment::bind());
        ON_BACKEND.with(|flag| flag.set(true));
        loop {
            serve_sessions(sessions);
            match jobs.recv_timeout(TICK) {
                Ok(job) => job(),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// 把每条流上排着的命令执行掉；`Shutdown` / 发送端消失 ⇒ 就地析构这条流。
    fn serve_sessions(sessions: &Sessions) {
        let mut guard = lock(sessions);
        let mut index = 0;
        while index < guard.len() {
            let mut finished = false;
            loop {
                match guard[index].commands.try_recv() {
                    Ok(StreamCommand::Play(ack)) => {
                        guard[index].errors.begin_run();
                        let result = guard[index].stream.play();
                        let _ = ack.send(result);
                    }
                    Ok(StreamCommand::Pause(ack)) => {
                        guard[index].errors.begin_stop();
                        let result = guard[index].stream.pause();
                        let _ = ack.send(result);
                    }
                    Ok(StreamCommand::Shutdown) => {
                        finished = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
            if finished {
                let _ = guard.remove(index);
            } else {
                index += 1;
            }
        }
    }

    /// 取锁；中毒（后端线程 panic 过）也继续用，⛔ 不让一次 panic 把音频永久锁死。
    fn lock(sessions: &Sessions) -> std::sync::MutexGuard<'_, Vec<Session>> {
        sessions.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// 把一段 `Result<T, DeviceError>` 工作送到音频后端线程上跑（见 [`backend`]）。
fn on_audio_thread<T, F>(work: F) -> Result<T, DeviceError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, DeviceError> + Send + 'static,
{
    backend::dispatch(work).unwrap_or_else(|| {
        Err(DeviceError::OwnerThread {
            reason: "音频后端线程不在（起不来 / 公寓绑不上 / 已退出）".to_owned(),
        })
    })
}

/// [`OutputStreamHandle::endpoint_probe`] 的产物：端点看护线程只拿这三个值，
#[derive(Clone)]
pub struct EndpointProbe {
    device_id: Option<String>,
    opened_default: bool,
    backend_errors: std::sync::Arc<BackendErrorLog>,
}

impl EndpointProbe {
    /// 与 [`OutputStreamHandle::poll_endpoint`] 逐字同源的端点判决。
    #[must_use]
    pub fn poll_endpoint(&self) -> EndpointHealth {
        let (lost, lost_kind) = self.backend_errors.endpoint_losses();
        let lost_kind = (lost > 0 && lost_kind != 0).then_some(lost_kind);

        if lost_kind.is_some() {
            return classify_endpoint(
                self.device_id.as_deref(),
                self.opened_default,
                None,
                true,
                lost_kind,
            );
        }

        let device_id = self.device_id.clone();
        let opened_default = self.opened_default;
        backend::dispatch(move || poll_endpoint_here(device_id.as_deref(), opened_default))
            .unwrap_or(EndpointHealth::Unknown)
    }
}

/// 已打开的输出流句柄。
pub struct OutputStreamHandle {
    /// 流的命令通道（启流 / 停流 / 收尾）。
    hosted: HostedStream,
    /// 打开时协商到的那台设备的显示名（`cpal::Device` 的 `Display`；**控制面**读，
    device_name: String,
    negotiated: NegotiatedConfig,
    /// 本次打开的协商 trace（[`negotiate_traced`] 的逐步记录；控制面诊断用，
    negotiation_trace: Vec<String>,
    backend_errors: Arc<BackendErrorLog>,
    /// 打开时那台设备的稳定标识（`cpal::DeviceId` 的 `Display`：`"wasapi:{...}"`）。
    device_id: Option<String>,
    /// 打开时选的是不是**系统默认**设备（`device_name == None` 那条路径）。
    opened_default: bool,
    /// 回调首帧自检的实时优先级探针（T-FIX-2014087；控制面读）。
    rt_priority: RtPriorityProbe,
}

impl OutputStreamHandle {
    /// 协商到的配置。
    #[must_use]
    pub const fn negotiated(&self) -> &NegotiatedConfig {
        &self.negotiated
    }

    /// 本次打开的协商 trace（见 [`negotiate_traced`]）。
    #[must_use]
    pub fn negotiation_trace(&self) -> &[String] {
        &self.negotiation_trace
    }

    /// 这台流的设备显示名（`enumerate_output_devices` 的 `DeviceInfo::name` 同源）。
    #[must_use]
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// 后端错误回调的**总**次数（运行期 + 关闭/停止期；错误回调只做自增，**从不打印**
    #[must_use]
    pub fn backend_errors(&self) -> u64 {
        self.backend_errors.counts().total()
    }

    /// 后端错误的两档读数 + 首条错误的种类/消息（控制面读）。
    #[must_use]
    pub fn backend_error_counts(&self) -> BackendErrorCounts {
        self.backend_errors.counts()
    }

    /// 回调线程的实时优先级快照（T-FIX-2014087；控制面低频读，不阻塞回调）。
    #[must_use]
    pub fn rt_priority(&self) -> RtPriorityReport {
        self.rt_priority.report()
    }

    /// 启动流（cpal 建的流默认是停止的，必须显式 `play`）。
    pub fn play(&self) -> Result<(), DeviceError> {
        self.hosted.play()
    }

    /// 这条流的端点现在还好不好（T-FIX-225；**控制面**按 1 Hz 调，别放进实时路径）。
    #[must_use]
    pub fn poll_endpoint(&self) -> EndpointHealth {
        self.endpoint_probe().poll_endpoint()
    }

    /// 一条端点判决探针：只复制 `device_id` / `opened_default` / 错误日志 `Arc`，
    #[must_use]
    pub fn endpoint_probe(&self) -> EndpointProbe {
        EndpointProbe {
            device_id: self.device_id.clone(),
            opened_default: self.opened_default,
            backend_errors: std::sync::Arc::clone(&self.backend_errors),
        }
    }

    /// 这条流打开时所用的设备稳定标识（`"wasapi:{...}"`；后端不报 id 时 `None`）。
    #[must_use]
    pub fn device_id(&self) -> Option<&str> {
        self.device_id.as_deref()
    }

    /// 这条流打开时是不是用的**系统默认**设备。
    #[must_use]
    pub const fn opened_default_device(&self) -> bool {
        self.opened_default
    }

    /// 暂停流。**先**把阶段切到关闭/停止期，再暂停 ⇒ 暂停/关流阶段到达的错误单独计。
    pub fn pause(&self) -> Result<(), DeviceError> {
        self.hosted.pause()
    }
}

impl std::fmt::Debug for OutputStreamHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputStreamHandle")
            .field("device_name", &self.device_name)
            .field("negotiated", &self.negotiated)
            .field("backend_errors", &self.backend_errors())
            .field("rt_priority", &self.rt_priority())
            .finish()
    }
}

/// 实时音频回调捕获到的 panic 计数（进程全局原子读数，供宿主诊断与告警）。
static RT_CALLBACK_PANICS: AtomicU64 = AtomicU64::new(0);

/// 自进程启动以来实时音频回调防火墙拦截到的 panic 次数（0 = 无故障）。
#[must_use]
pub fn rt_callback_panic_count() -> u64 {
    RT_CALLBACK_PANICS.load(Ordering::Relaxed)
}

/// 实时音频回调 panic 防火墙：禁止任何 unwind 跨过 `extern "C"` 音频回调边界。
/// 捕获 panic 时立刻将输出缓冲清零（防止爆音/残留噪声）并递增原子故障计数。
#[inline]
fn guard_rt_callback(data: &mut [f32], body: impl FnOnce(&mut [f32])) -> bool {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(data)));
    if result.is_err() {
        data.fill(0.0);
        RT_CALLBACK_PANICS.fetch_add(1, Ordering::Relaxed);
        false
    } else {
        true
    }
}

/// **cpal 数据回调的完整负载** —— 本函数就是"回调体"本身（外层带 panic 防火墙）。
pub fn render_callback(runtime: &mut EngineRuntime, data: &mut [f32], channels: u16) {
    guard_rt_callback(data, |buf| {
        runtime.process_quantum(buf, channels);
    });
}

/// **相邻回调播放时间戳的跳跃帧数**（纯函数，便于无声卡单测）。
#[must_use]
pub fn callback_gap_frames(
    previous_playback: Option<cpal::StreamInstant>,
    playback: cpal::StreamInstant,
    expected_frames: usize,
    sample_rate: u32,
) -> u64 {
    let previous = some_or_return!(previous_playback, 0);
    callback_gap_frames_for(
        playback.checked_duration_since(previous),
        expected_frames,
        sample_rate,
    )
}

/// **已经量出间隔**的跳跃帧数（纯函数；T-FIX-409）。
///
/// T-FIX-2016817：只有间隔超过期望周期的 **1.5 倍**才算跳跃（xrun）。
/// 旧口径「超出期望 1 帧即记」把墙钟抖动、设备时钟与墙钟的漂移、
/// padding 粒度量化全部记成欠载 —— 空工程、无播放无录音时计数也能
/// 从 348 一路涨到 14951（ISS-MXJLTSRT-65F30E）。半个周期的容差吸收
/// 这些正常误差；超过 1.5 倍意味着真的错过了回调截止期（共享模式
/// 缓冲通常为 2 个周期，此时已逼近排空），返回超出期望的帧数。
#[must_use]
pub fn callback_gap_frames_for(
    elapsed: Option<Duration>,
    expected_frames: usize,
    sample_rate: u32,
) -> u64 {
    let elapsed = some_or_return!(elapsed, 0);
    let expected_frames = ok_or_return!(u64::try_from(expected_frames), 0);
    if expected_frames == 0 || sample_rate == 0 {
        return 0;
    }
    let elapsed_frames = elapsed.as_nanos().saturating_mul(u128::from(sample_rate)) / 1_000_000_000;
    let elapsed_frames = u64::try_from(elapsed_frames).unwrap_or(u64::MAX);
    if elapsed_frames > expected_frames.saturating_add(expected_frames / 2) {
        elapsed_frames.saturating_sub(expected_frames)
    } else {
        0
    }
}

/// **回调时间戳观测器**（每个输出流一个；住在 cpal 数据回调的闭包里）。
pub struct CallbackGapObserver {
    sample_rate: u32,
    previous_playback: Option<cpal::StreamInstant>,
    /// 上一个回调的帧数：相邻播放时间戳的间隔对应的是**上一**缓冲的
    /// 时长，拿本次帧数当期望会在变长缓冲下系统性误报（T-FIX-2016817）。
    previous_frames: usize,
}

impl CallbackGapObserver {
    /// 新建观测器（首个回调没有参照）。
    #[must_use]
    pub const fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            previous_playback: None,
            previous_frames: 0,
        }
    }

    /// 观察一次回调并把本次播放时间戳记为下一次的参照；返回跳跃帧数。
    /// `frames` 是本次回调的帧数，只作下一次的期望。
    pub fn observe(&mut self, playback: cpal::StreamInstant, frames: usize) -> u64 {
        let gap = callback_gap_frames(
            self.previous_playback,
            playback,
            self.previous_frames,
            self.sample_rate,
        );
        self.previous_playback = Some(playback);
        self.previous_frames = frames;
        gap
    }
}

/// **带时间戳观测的等率输出回调体** —— [`open_output`] 的直通腿调用它。
pub fn render_callback_observed(
    runtime: &mut EngineRuntime,
    data: &mut [f32],
    channels: u16,
    info: &cpal::OutputCallbackInfo,
    observer: &mut CallbackGapObserver,
) {
    let channels = usize::from(channels.max(1));
    let expected_frames = data.len() / channels;
    let gap = observer.observe(info.timestamp().playback, expected_frames);
    render_callback_with_gap(runtime, data, channels as u16, gap);
}

/// **已算出跳跃帧数**的输出回调体（T-FIX-409）：自研 WASAPI 腿没有
pub fn render_callback_with_gap(
    runtime: &mut EngineRuntime,
    data: &mut [f32],
    channels: u16,
    gap: u64,
) {
    runtime.record_callback_gap(gap);
    render_callback(runtime, data, channels);
}

/// ⭐ **带采样率转换的输出回调状态**（T-FIX-72）：设备率 ≠ 工程率时，
pub struct ConvertedOutput {
    /// T-FIX-2004545：运行时**恒装箱**。`EngineRuntime` 约 180 KiB，按值内联进
    runtime: Box<EngineRuntime>,
    converter: crate::resample::RateConverter,
    /// 一个工程率量子的交错暂存（`DEFAULT_BLOCK_FRAMES × channels`，构造期分配）。
    scratch: Box<[f32]>,
}

impl ConvertedOutput {
    /// 按协商结果组装。`negotiated.resampling()` 为假（等率）⇒ 返回 `None`
    #[must_use]
    pub fn new(runtime: Box<EngineRuntime>, negotiated: &NegotiatedConfig) -> Option<Self> {
        let converter = crate::resample::RateConverter::new(
            negotiated.source_rate,
            negotiated.sample_rate,
            negotiated.channels,
        )?;
        Some(Self::from_converter(
            runtime,
            converter,
            negotiated.channels,
        ))
    }

    /// 按显式两侧采样率组装（判据 ㊻ 用：集成判据构造不出 `cpal` 的协商类型，
    #[must_use]
    pub fn with_rates(
        runtime: Box<EngineRuntime>,
        source_rate: u32,
        device_rate: u32,
        channels: u16,
    ) -> Option<Self> {
        let converter = crate::resample::RateConverter::new(source_rate, device_rate, channels)?;
        Some(Self::from_converter(runtime, converter, channels))
    }

    /// 用一台**已建好**的转换器装配（[`open_output`] 用：先在运行时之外建
    pub(crate) fn from_converter(
        runtime: Box<EngineRuntime>,
        converter: crate::resample::RateConverter,
        channels: u16,
    ) -> Self {
        let frames = DEFAULT_BLOCK_FRAMES * usize::from(channels.max(1));
        Self {
            runtime,
            converter,
            scratch: vec![0.0f32; frames].into_boxed_slice(),
        }
    }

    /// 转换器（控制面读两侧采样率与帧数记账）。
    #[must_use]
    pub const fn converter(&self) -> &crate::resample::RateConverter {
        &self.converter
    }

    /// 运行时统计（与 [`EngineRuntime::stats`] 同一份读数）。
    #[must_use]
    pub fn stats(&self) -> EngineStats {
        self.runtime.stats()
    }
}

impl std::fmt::Debug for ConvertedOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConvertedOutput")
            .field("converter", &self.converter)
            .field("stats", &self.stats())
            .finish()
    }
}

/// **带转换的 cpal 数据回调的完整负载** —— 与 [`render_callback`] 同款理由
pub fn render_callback_converted(state: &mut ConvertedOutput, data: &mut [f32], channels: u16) {
    guard_rt_callback(data, |out| {
        let ConvertedOutput {
            runtime,
            converter,
            scratch,
        } = state;
        let channels = usize::from(channels.max(1));
        let total_frames = out.len() / channels;
        let mut filled = 0usize;
        converter.drain_ready(out, &mut filled);
        while filled < total_frames {
            runtime.process_quantum(scratch, channels as u16);
            let frames = scratch.len() / channels;
            for index in 0..frames {
                let frame = &scratch[index * channels..(index + 1) * channels];
                converter.push_frame(frame, out, &mut filled);
            }
        }
    });
}

/// **带时间戳观测的异率输出回调体** —— [`open_output`] 的转换腿调用它。
pub fn render_callback_converted_observed(
    state: &mut ConvertedOutput,
    data: &mut [f32],
    channels: u16,
    info: &cpal::OutputCallbackInfo,
    observer: &mut CallbackGapObserver,
) {
    let channels_usize = usize::from(channels.max(1));
    let expected_frames = data.len() / channels_usize;
    let gap = observer.observe(info.timestamp().playback, expected_frames);
    render_callback_converted_with_gap(state, data, channels, gap);
}

/// **已算出跳跃帧数**的异率输出回调体（T-FIX-409）—— 与
pub fn render_callback_converted_with_gap(
    state: &mut ConvertedOutput,
    data: &mut [f32],
    channels: u16,
    gap: u64,
) {
    state.runtime.record_callback_gap(gap);
    render_callback_converted(state, data, channels);
}

/// **音频回调健康读数的一行诊断文本**（UI 状态行/`--latency` 共用同一个纯函数）。
#[must_use]
pub fn audio_callback_health_line(stats: &EngineStats, sample_rate: u32) -> String {
    if stats.xrun_count == 0 {
        return "音频回调：连续（xrun 0）".to_owned();
    }
    if sample_rate == 0 {
        return format!(
            "音频回调：xrun {} 次 · 最大间隔 {} 帧",
            stats.xrun_count, stats.max_gap_frames
        );
    }
    let max_ms = stats.max_gap_frames as f64 * 1_000.0 / f64::from(sample_rate);
    format!(
        "音频回调：xrun {} 次 · 最大间隔 {} 帧（{max_ms:.1} ms）",
        stats.xrun_count, stats.max_gap_frames
    )
}

/// 以已装箱的 [`EngineRuntime`] 打开默认输出设备，避免在调用栈上按值搬运整份运行时
pub fn open_output_boxed(
    want: &EngineConfig,
    runtime: Box<EngineRuntime>,
) -> Result<OutputStreamHandle, DeviceError> {
    open_output_boxed_impl(want, runtime, None)
}

/// ⭐ **按名打开输出设备**（T-FIX-71）：`device_name` 是用户在音频设置里
pub fn open_output_boxed_named(
    want: &EngineConfig,
    runtime: Box<EngineRuntime>,
    device_name: Option<&str>,
) -> Result<OutputStreamHandle, DeviceError> {
    open_output_boxed_impl(want, runtime, device_name)
}

/// [`open_output_boxed`] 与 [`open_output_boxed_named`] 的**唯一实现**：
fn open_output_boxed_impl(
    want: &EngineConfig,
    runtime: Box<EngineRuntime>,
    device_name: Option<&str>,
) -> Result<OutputStreamHandle, DeviceError> {
    if want.share_mode == ShareMode::RequireExclusive {
        return Err(DeviceError::ExclusiveModeUnsupported);
    }
    let want = *want;
    let device_name = device_name.map(str::to_owned);

    let (commands_tx, commands_rx) = std::sync::mpsc::channel();
    let wanted = want;
    let wanted_name = device_name.clone();
    let info = backend::dispatch(move || -> Result<StreamInfo, DeviceError> {
        let opened = open_stream_on_this_thread(&wanted, runtime, wanted_name.as_deref())?;
        backend::register_session(
            opened.stream,
            commands_rx,
            Arc::clone(&opened.info.backend_errors),
        );
        Ok(opened.info)
    })
    .ok_or_else(|| DeviceError::OwnerThread {
        reason: "音频后端线程不在（起不来 / 公寓绑不上 / 已退出）".to_owned(),
    })??;

    Ok(OutputStreamHandle {
        hosted: HostedStream {
            commands: commands_tx,
        },
        device_name: info.device_name,
        negotiated: info.negotiated,
        negotiation_trace: info.negotiation_trace,
        backend_errors: info.backend_errors,
        device_id: info.device_id,
        opened_default: info.opened_default,
        rt_priority: info.rt_priority,
    })
}

/// 建流线程向调用方报告的**读数**（不含流本身 —— 流留在后端线程上）。
struct StreamInfo {
    device_name: String,
    negotiated: NegotiatedConfig,
    negotiation_trace: Vec<String>,
    backend_errors: Arc<BackendErrorLog>,
    device_id: Option<String>,
    opened_default: bool,
    rt_priority: RtPriorityProbe,
}

/// 建流线程产出的**流 + 读数**：流不出后端线程，读数经 channel 送出去。
struct OpenedStream {
    stream: Hosted,
    info: StreamInfo,
}

/// **真正持有设备的那一半流**：谁建的流，就在谁的线程上启停与析构。
enum Hosted {
    Cpal(cpal::Stream),
    #[cfg(windows)]
    Wasapi(wasapi_output::StreamHandle),
}

impl Hosted {
    /// 启流（`cpal` 的流默认是停的，必须显式启）。
    fn play(&self) -> Result<(), DeviceError> {
        match self {
            Self::Cpal(stream) => stream.play().map_err(DeviceError::Backend),
            #[cfg(windows)]
            Self::Wasapi(handle) => handle.play(),
        }
    }

    /// 停流。
    fn pause(&self) -> Result<(), DeviceError> {
        match self {
            Self::Cpal(stream) => stream.pause().map_err(DeviceError::Backend),
            #[cfg(windows)]
            Self::Wasapi(handle) => handle.pause(),
        }
    }
}

/// 一条流收到的控制命令（[`HostedStream`] 是唯一发送端）。
enum StreamCommand {
    /// 启流 + 回执。
    Play(std::sync::mpsc::Sender<Result<(), DeviceError>>),
    /// 停流 + 回执。
    Pause(std::sync::mpsc::Sender<Result<(), DeviceError>>),
    /// 收尾：后端线程就地析构这条流。
    Shutdown,
}

/// **一条流在调用方手里的唯一形态**：一串命令 + 一个"流活在后端线程上"的承诺。
struct HostedStream {
    commands: std::sync::mpsc::Sender<StreamCommand>,
}

impl HostedStream {
    /// 启动这条流。
    fn play(&self) -> Result<(), DeviceError> {
        self.request(StreamCommand::Play)
    }

    /// 暂停这条流。
    fn pause(&self) -> Result<(), DeviceError> {
        self.request(StreamCommand::Pause)
    }

    /// 发一条命令并等后端线程回执。
    fn request(
        &self,
        make: fn(std::sync::mpsc::Sender<Result<(), DeviceError>>) -> StreamCommand,
    ) -> Result<(), DeviceError> {
        let (ack_tx, ack_rx) = std::sync::mpsc::channel();
        self.commands
            .send(make(ack_tx))
            .map_err(|_| DeviceError::OwnerThread {
                reason: "音频后端线程已退出（命令发不出去）".to_owned(),
            })?;
        ack_rx.recv().map_err(|_| DeviceError::OwnerThread {
            reason: "音频后端线程在回执前退出".to_owned(),
        })?
    }
}

/// 句柄一丢 ⇒ 流必须停：真正的 `cpal::Stream` 析构发生在**后端线程**上
impl Drop for HostedStream {
    fn drop(&mut self) {
        let _ = self.commands.send(StreamCommand::Shutdown);
    }
}

/// 回调线程的实时优先级规格：Linux `SCHED_FIFO` 80；macOS 用请求块长换算
fn callback_realtime_spec(negotiated: &NegotiatedConfig, block_frames: u32) -> RtPrioritySpec {
    #[cfg(target_os = "macos")]
    let macos = {
        let sample_rate = negotiated.sample_rate.max(1);
        let block_frames = block_frames.max(1);
        let period_us = u32::try_from(
            u64::from(block_frames).saturating_mul(1_000_000) / u64::from(sample_rate),
        )
        .unwrap_or(u32::MAX)
        .max(1);
        let computation_us = (period_us / 2).max(1);
        Some(crate::rt_priority::MacosTimeConstraint {
            period_us,
            computation_us,
            constraint_us: period_us,
            preemptible: false,
        })
    };
    #[cfg(not(target_os = "macos"))]
    let macos = {
        let _ = (negotiated, block_frames);
        None
    };
    RtPrioritySpec {
        scheduler: RtScheduler::Fifo,
        priority: 80,
        macos,
    }
}

/// 在**后端线程**上完成选设备、协商与建流 —— **Windows 输出腿**（自研 WASAPI，
#[cfg(windows)]
fn open_stream_on_this_thread(
    want: &EngineConfig,
    runtime: Box<EngineRuntime>,
    device_name: Option<&str>,
) -> Result<OpenedStream, DeviceError> {
    let target = wasapi_output::probe(device_name)?;
    let opened_default = device_name.is_none();
    let (negotiated, negotiation_trace) = negotiate_traced(&target.supported, want);
    let negotiated = negotiated?;
    let channels = negotiated.channels;
    let backend_errors = Arc::new(BackendErrorLog::new());
    let rt_priority = RtPriorityProbe::new(callback_realtime_spec(&negotiated, want.block_frames));
    let info = StreamInfo {
        device_name: target.device_name.clone(),
        negotiated,
        negotiation_trace,
        backend_errors: Arc::clone(&backend_errors),
        device_id: target.device_id.clone(),
        opened_default,
        rt_priority,
    };

    let converter = crate::resample::RateConverter::new(
        info.negotiated.source_rate,
        info.negotiated.sample_rate,
        channels,
    );
    let fill: wasapi_output::Fill = if let Some(converter) = converter {
        let mut state = ConvertedOutput::from_converter(runtime, converter, channels);
        let probe = info.rt_priority.clone();
        Box::new(move |data: &mut [f32], channels: u16, gap: u64| {
            probe.attempt_once();
            render_callback_converted_with_gap(&mut state, data, channels, gap);
        })
    } else {
        let mut runtime = *runtime;
        let probe = info.rt_priority.clone();
        Box::new(move |data: &mut [f32], channels: u16, gap: u64| {
            probe.attempt_once();
            render_callback_with_gap(&mut runtime, data, channels, gap);
        })
    };
    let stream = wasapi_output::open(target, fill, backend_errors)?;
    Ok(OpenedStream {
        stream: Hosted::Wasapi(stream),
        info,
    })
}

/// 在**后端线程**上完成枚举、协商与建流（T-FIX-225 返工的落点；**非 Windows** 的 cpal 腿）。
#[cfg(not(windows))]
fn open_stream_on_this_thread(
    want: &EngineConfig,
    mut runtime: Box<EngineRuntime>,
    device_name: Option<&str>,
) -> Result<OpenedStream, DeviceError> {
    let host = cpal::default_host();
    let device: Device = select_output_device(&host, device_name)?;
    let device_id = device.id().ok().map(|id| id.to_string());
    let opened_default = device_name.is_none();
    let device_name = device.to_string();
    let supported: Vec<SupportedStreamConfigRange> = device.supported_output_configs()?.collect();
    let (negotiated, negotiation_trace) = negotiate_traced(&supported, want);
    let negotiated = negotiated?;

    let stream_config = StreamConfig {
        channels: negotiated.channels,
        sample_rate: negotiated.sample_rate,
        buffer_size: negotiated.buffer_size,
    };
    let channels = negotiated.channels;
    let backend_errors = Arc::new(BackendErrorLog::new());
    let error_counter = Arc::clone(&backend_errors);
    let error_counter_converted = Arc::clone(&backend_errors);

    let converter = crate::resample::RateConverter::new(
        negotiated.source_rate,
        negotiated.sample_rate,
        negotiated.channels,
    );
    let rt_priority = RtPriorityProbe::new(callback_realtime_spec(&negotiated, want.block_frames));
    let stream = if let Some(converter) = converter {
        let mut state = ConvertedOutput::from_converter(runtime, converter, channels);
        let mut gap_observer = CallbackGapObserver::new(negotiated.sample_rate);
        let probe = rt_priority.clone();
        device.build_output_stream::<f32, _, _>(
            stream_config,
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                probe.attempt_once();
                render_callback_converted_observed(
                    &mut state,
                    data,
                    channels,
                    info,
                    &mut gap_observer,
                );
            },
            move |error: cpal::Error| {
                error_counter_converted.record(&error);
            },
            Some(STREAM_OPEN_TIMEOUT),
        )?
    } else {
        let mut gap_observer = CallbackGapObserver::new(negotiated.sample_rate);
        let probe = rt_priority.clone();
        device.build_output_stream::<f32, _, _>(
            stream_config,
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                probe.attempt_once();
                render_callback_observed(&mut runtime, data, channels, info, &mut gap_observer);
            },
            move |error: cpal::Error| {
                error_counter.record(&error);
            },
            Some(STREAM_OPEN_TIMEOUT),
        )?
    };

    Ok(OpenedStream {
        stream: Hosted::Cpal(stream),
        info: StreamInfo {
            device_name,
            negotiated,
            negotiation_trace,
            backend_errors,
            device_id,
            opened_default,
            rt_priority,
        },
    })
}

/// 用给定配置与预构造的 [`EngineRuntime`] 打开默认输出设备。
pub fn open_output(
    want: &EngineConfig,
    runtime: EngineRuntime,
) -> Result<OutputStreamHandle, DeviceError> {
    open_output_boxed(want, Box::new(runtime))
}

/// ⭐ **按名打开输出设备**（T-FIX-71）：[`open_output_boxed_named`] 的
pub fn open_output_named(
    want: &EngineConfig,
    runtime: EngineRuntime,
    device_name: Option<&str>,
) -> Result<OutputStreamHandle, DeviceError> {
    open_output_boxed_named(want, Box::new(runtime), device_name)
}

/// **cpal 输入回调的完整负载** —— 本函数就是"录音回调体"本身。
pub fn capture_callback(sender: &mut RecordSender, data: &[f32], channels: u16) {
    let _ = capture_callback_with_monitor(sender, None, data, channels);
}

/// **cpal 输入回调的完整负载（含监听扇出）** —— [`capture_callback`] 的监听版。
pub fn capture_callback_with_monitor(
    sender: &mut RecordSender,
    monitor: Option<&mut InputMonitorProducer>,
    data: &[f32],
    channels: u16,
) -> (usize, usize) {
    crate::input_monitor::capture_callback_with_monitor(sender, monitor, data, channels)
}

/// 已打开的**输入**流句柄（录音侧）。
pub struct InputStreamHandle {
    /// ⭐ **T-FIX-225 返工**：捕获流长在[音频后端线程](backend)上，句柄只持有命令通道
    hosted: HostedStream,
    /// 打开时协商到的那台设备的显示名（控制面读，不在实时路径上）。
    device_name: String,
    negotiated: NegotiatedConfig,
    /// 本次打开的协商 trace（[`negotiate_input_traced`] 的逐步记录；
    negotiation_trace: Vec<String>,
    backend_errors: Arc<BackendErrorLog>,
    /// 打开时那台设备的稳定标识（`"wasapi:{...}"`；后端不报 id 时 `None`）。
    device_id: Option<String>,
    /// 打开时用的是不是**系统默认**输入设备（见 [`InputStreamHandle::opened_default_device`]）。
    opened_default: bool,
}

impl InputStreamHandle {
    /// 协商到的配置。
    #[must_use]
    pub const fn negotiated(&self) -> &NegotiatedConfig {
        &self.negotiated
    }

    /// 本次打开的协商 trace（见 [`negotiate_input_traced`]）。
    #[must_use]
    pub fn negotiation_trace(&self) -> &[String] {
        &self.negotiation_trace
    }

    /// 这台流的设备显示名。
    #[must_use]
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// 后端错误回调的**总**次数（运行期 + 关闭/停止期；只增的原子量）。
    #[must_use]
    pub fn backend_errors(&self) -> u64 {
        self.backend_errors.counts().total()
    }

    /// 后端错误的两档读数 + 首条错误的种类/消息（控制面读）。
    #[must_use]
    pub fn backend_error_counts(&self) -> BackendErrorCounts {
        self.backend_errors.counts()
    }

    /// **端点失效**读数的 `(次数, 首条种类编号)`（录音侧控制面读）。
    #[must_use]
    pub fn endpoint_losses(&self) -> (u64, u8) {
        self.backend_errors.endpoint_losses()
    }

    /// 这条捕获流的**端点健康**（T-FIX-538；与 [`OutputStreamHandle::poll_endpoint`]
    #[must_use]
    pub fn poll_endpoint(&self) -> EndpointHealth {
        input_endpoint_health(
            &self.backend_errors,
            self.device_id.as_deref(),
            self.opened_default,
        )
    }

    /// 端点健康的**可分离探针**（见 [`InputEndpointProbe`]）：与 [`Self::poll_endpoint`]
    #[must_use]
    pub fn endpoint_probe(&self) -> InputEndpointProbe {
        InputEndpointProbe {
            backend_errors: Arc::clone(&self.backend_errors),
            opened_id: self.device_id.clone(),
            opened_default: self.opened_default,
        }
    }

    /// 这条流打开时所用的设备稳定标识（`"wasapi:{...}"`；后端不报 id 时 `None`）。
    #[must_use]
    pub fn device_id(&self) -> Option<&str> {
        self.device_id.as_deref()
    }

    /// 这条流打开时是不是用的**系统默认**输入设备。
    #[must_use]
    pub const fn opened_default_device(&self) -> bool {
        self.opened_default
    }

    /// 启动捕获。
    pub fn play(&self) -> Result<(), DeviceError> {
        self.hosted.play()
    }

    /// 暂停捕获。**先**把阶段切到关闭/停止期，再暂停。
    pub fn pause(&self) -> Result<(), DeviceError> {
        self.hosted.pause()
    }
}

impl std::fmt::Debug for InputStreamHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputStreamHandle")
            .field("device_name", &self.device_name)
            .field("negotiated", &self.negotiated)
            .field("backend_errors", &self.backend_errors())
            .finish()
    }
}

/// 打开默认**输入**设备，并把捕获到的样本推进 [`RecordSender`]（录音侧）。
pub fn open_input(
    want: &EngineConfig,
    sender: RecordSender,
) -> Result<InputStreamHandle, DeviceError> {
    open_input_impl(want, sender, None, None)
}

/// 打开默认**输入**设备并同时把捕获到的样本扇出到监听抽头（T-FIX-2005372）。
pub fn open_input_monitored(
    want: &EngineConfig,
    sender: RecordSender,
    monitor: Option<InputMonitorProducer>,
) -> Result<InputStreamHandle, DeviceError> {
    open_input_impl(want, sender, monitor, None)
}

/// ⭐ **按名打开输入设备**（T-FIX-71）：`device_name` 是用户在音频设置里
pub fn open_input_named(
    want: &EngineConfig,
    sender: RecordSender,
    device_name: Option<&str>,
) -> Result<InputStreamHandle, DeviceError> {
    open_input_impl(want, sender, None, device_name)
}

/// ⭐ **按名打开输入设备并扇出监听抽头**（T-FIX-2005372）：`device_name` 是用户在音频设置里
pub fn open_input_named_monitored(
    want: &EngineConfig,
    sender: RecordSender,
    monitor: Option<InputMonitorProducer>,
    device_name: Option<&str>,
) -> Result<InputStreamHandle, DeviceError> {
    open_input_impl(want, sender, monitor, device_name)
}

/// [`open_input`] 与 [`open_input_named`] 的**唯一实现**：
fn open_input_impl(
    want: &EngineConfig,
    sender: RecordSender,
    monitor: Option<InputMonitorProducer>,
    device_name: Option<&str>,
) -> Result<InputStreamHandle, DeviceError> {
    if want.share_mode == ShareMode::RequireExclusive {
        return Err(DeviceError::ExclusiveModeUnsupported);
    }
    let want = *want;
    let device_name = device_name.map(str::to_owned);

    let (commands_tx, commands_rx) = std::sync::mpsc::channel();
    let info = backend::dispatch(move || -> Result<InputStreamInfo, DeviceError> {
        let opened = open_input_on_backend(&want, sender, monitor, device_name.as_deref())?;
        backend::register_session(
            opened.stream,
            commands_rx,
            Arc::clone(&opened.info.backend_errors),
        );
        Ok(opened.info)
    })
    .ok_or_else(|| DeviceError::OwnerThread {
        reason: "音频后端线程不在（起不来 / 公寓绑不上 / 已退出）".to_owned(),
    })??;

    Ok(InputStreamHandle {
        hosted: HostedStream {
            commands: commands_tx,
        },
        device_name: info.device_name,
        negotiated: info.negotiated,
        negotiation_trace: info.negotiation_trace,
        backend_errors: info.backend_errors,
        device_id: info.device_id,
        opened_default: info.opened_default,
    })
}

/// 捕获流在**后端线程**上建好之后的读数（流本身留在那条线程上）。
struct InputStreamInfo {
    device_name: String,
    negotiated: NegotiatedConfig,
    negotiation_trace: Vec<String>,
    backend_errors: Arc<BackendErrorLog>,
    /// 打开时那台设备的稳定标识（`"wasapi:{...}"`；后端不报 id 时 `None`）。
    device_id: Option<String>,
    /// 打开时是不是用的**系统默认**输入设备（`device_name.is_none()`）。
    opened_default: bool,
}

/// 捕获流 + 读数：流不出后端线程。
struct OpenedInput {
    stream: Hosted,
    info: InputStreamInfo,
}

/// 输入开流的**候选格式表**（T-FIX-2019920 F1，纯函数）：协商首选在前，
/// 其次设备默认（mix）格式原样，再次其余支持范围按「声道合 → 率近 → 格式序」
/// 排。建流逐个试，Initialize 被拒（如虚拟驱动只认 mix 格式）时落到下一候选，
/// ⛔ 不静默换设备；全部失败时错误里逐条列出试过的格式。
fn input_open_candidates(
    supported: &[SupportedStreamConfigRange],
    default_config: Option<(u16, u32, SampleFormat)>,
    want: &EngineConfig,
) -> Vec<NegotiatedConfig> {
    let target_rate = want.requested_device_rate();
    let mut out: Vec<NegotiatedConfig> = Vec::new();
    let push = |cfg: NegotiatedConfig, out: &mut Vec<NegotiatedConfig>| {
        if cfg.channels > 0
            && cfg.sample_rate > 0
            && !out.iter().any(|seen| {
                seen.channels == cfg.channels
                    && seen.sample_rate == cfg.sample_rate
                    && seen.sample_format == cfg.sample_format
            })
        {
            out.push(cfg);
        }
    };
    if let Ok(negotiated) = negotiate_input(supported, want) {
        push(negotiated, &mut out);
    }
    if let Some((channels, sample_rate, sample_format)) = default_config {
        push(
            NegotiatedConfig {
                channels,
                sample_rate,
                source_rate: want.sample_rate,
                buffer_size: BufferSize::Default,
                sample_format,
                share_mode: ShareMode::Shared,
                fixed_block_accepted: false,
            },
            &mut out,
        );
    }
    let mut rest: Vec<NegotiatedConfig> = supported
        .iter()
        .map(|range| {
            let rate = if range.contains_rate(target_rate) {
                target_rate
            } else {
                SampleRate::ALL
                    .iter()
                    .map(|rate| rate.hz())
                    .filter(|rate| range.contains_rate(*rate))
                    .min_by_key(|rate| rate.abs_diff(target_rate))
                    .unwrap_or_else(|| range.min_sample_rate().max(1))
            };
            finish(range, want, rate)
        })
        .collect();
    rest.sort_by_key(|cfg| {
        (
            cfg.channels != want.channels,
            cfg.sample_rate.abs_diff(target_rate),
            sample_format_rank(cfg.sample_format),
        )
    });
    for cfg in rest {
        push(cfg, &mut out);
    }
    out.truncate(8);
    out
}

/// 按候选格式的类型建一条输入流：非 `f32` 样本在回调里分块转 `f32`
/// （栈缓冲、零分配），再走同一条捕获路径。
fn build_input_typed(
    device: &Device,
    cfg: &NegotiatedConfig,
    sender: RecordSender,
    monitor: Option<InputMonitorProducer>,
    backend_errors: &Arc<BackendErrorLog>,
) -> Result<cpal::Stream, cpal::Error> {
    fn build<T>(
        device: &Device,
        cfg: &NegotiatedConfig,
        mut sender: RecordSender,
        mut monitor: Option<InputMonitorProducer>,
        backend_errors: &Arc<BackendErrorLog>,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: cpal::SizedSample,
        f32: cpal::FromSample<T>,
    {
        let channels = cfg.channels;
        let error_counter = Arc::clone(backend_errors);
        device.build_input_stream::<T, _, _>(
            StreamConfig {
                channels: cfg.channels,
                sample_rate: cfg.sample_rate,
                buffer_size: cfg.buffer_size,
            },
            move |data: &[T], _info: &cpal::InputCallbackInfo| {
                let mut converted = [0.0_f32; 1024];
                for chunk in data.chunks(converted.len()) {
                    for (dst, src) in converted.iter_mut().zip(chunk) {
                        *dst = src.to_sample::<f32>();
                    }
                    let _ = capture_callback_with_monitor(
                        &mut sender,
                        monitor.as_mut(),
                        &converted[..chunk.len()],
                        channels,
                    );
                }
            },
            move |error: cpal::Error| {
                error_counter.record(&error);
            },
            Some(STREAM_OPEN_TIMEOUT),
        )
    }
    match cfg.sample_format {
        SampleFormat::F32 => build::<f32>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::F64 => build::<f64>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::I8 => build::<i8>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::I16 => build::<i16>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::I24 => build::<cpal::I24>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::I32 => build::<i32>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::U8 => build::<u8>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::U16 => build::<u16>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::U24 => build::<cpal::U24>(device, cfg, sender, monitor, backend_errors),
        SampleFormat::U32 => build::<u32>(device, cfg, sender, monitor, backend_errors),
        other => Err(cpal::Error::with_message(
            cpal::ErrorKind::UnsupportedConfig,
            format!("input sample format {other:?} has no capture conversion"),
        )),
    }
}

/// [`open_input_impl`] 的**本体**：只在后端线程上执行（⚠ 在界面线程上调用会踩回
/// 后端线程的 COM 公寓）。候选格式逐个**试建流**（探针流用哑环、建好即拆），
/// 首个能 Initialize 的候选再用真环建流——真环的发送端只能被一条流消费，
/// 试错不能烧掉它（T-FIX-2019920 F1）。
fn open_input_on_backend(
    want: &EngineConfig,
    sender: RecordSender,
    monitor: Option<InputMonitorProducer>,
    device_name: Option<&str>,
) -> Result<OpenedInput, DeviceError> {
    let host = cpal::default_host();
    let device: Device = select_input_device(&host, device_name)?;
    let opened_default = device_name.is_none();
    let device_id = device.id().ok().map(|id| id.to_string());
    let device_name = device.to_string();
    let supported: Vec<SupportedStreamConfigRange> = device.supported_input_configs()?.collect();
    if supported.is_empty() {
        return Err(DeviceError::NoSupportedInputConfigs);
    }
    let (_negotiated, mut negotiation_trace) = negotiate_input_traced(&supported, want);
    let default_config = device.default_input_config().ok().map(|config| {
        (
            config.channels(),
            config.sample_rate(),
            config.sample_format(),
        )
    });
    let candidates = input_open_candidates(&supported, default_config, want);
    let backend_errors = Arc::new(BackendErrorLog::new());
    let mut attempts: Vec<String> = Vec::new();
    let mut chosen: Option<NegotiatedConfig> = None;
    for cfg in &candidates {
        let (probe_sender, _probe_receiver) = crate::record::record_channel(1, cfg.channels.max(1));
        match build_input_typed(&device, cfg, probe_sender, None, &backend_errors) {
            Ok(probe_stream) => {
                drop(probe_stream);
                negotiation_trace.push(format!(
                    "open-input: candidate {} ch @ {} Hz {:?} accepted",
                    cfg.channels, cfg.sample_rate, cfg.sample_format
                ));
                chosen = Some(*cfg);
                break;
            }
            Err(error) => {
                negotiation_trace.push(format!(
                    "open-input: candidate {} ch @ {} Hz {:?} refused: {error}",
                    cfg.channels, cfg.sample_rate, cfg.sample_format
                ));
                attempts.push(format!(
                    "{}ch @ {}Hz {:?}: {error}",
                    cfg.channels, cfg.sample_rate, cfg.sample_format
                ));
            }
        }
    }
    let Some(negotiated) = chosen else {
        return Err(DeviceError::Backend(cpal::Error::with_message(
            cpal::ErrorKind::UnsupportedConfig,
            format!(
                "input device \"{device_name}\" refused every candidate format \
                 (tried {}); device offers {}",
                attempts.join("; "),
                describe(&supported)
            ),
        )));
    };
    let mut monitor = monitor;
    if let Some(monitor) = monitor.as_mut() {
        monitor.configure_rate(negotiated.sample_rate, want.sample_rate);
    }
    let stream = build_input_typed(&device, &negotiated, sender, monitor, &backend_errors)
        .map_err(|error| {
            DeviceError::Backend(cpal::Error::with_message(
                error.kind(),
                format!(
                    "input device \"{device_name}\" accepted {}ch @ {}Hz {:?} on probe \
                     but refused the real stream: {error}",
                    negotiated.channels, negotiated.sample_rate, negotiated.sample_format
                ),
            ))
        })?;

    Ok(OpenedInput {
        stream: Hosted::Cpal(stream),
        info: InputStreamInfo {
            device_name,
            negotiated,
            negotiation_trace,
            backend_errors,
            device_id,
            opened_default,
        },
    })
}

/// ⭐ 设备测试音的频率（Hz）（T-FIX-71）：1 kHz 是 Logic 等宿主 I/O 测试的
pub const TEST_TONE_FREQ_HZ: f64 = 1_000.0;

/// ⭐ 设备测试音的峰值电平（dBFS）：−12 dBFS —— 听得清，又离满幅足够远，
pub const TEST_TONE_LEVEL_DBFS: f64 = -12.0;

/// ⭐ 设备测试音的时长（秒）：约 1 秒（够听清"响了"，不至于变成噪音折磨）。
pub const TEST_TONE_SECONDS: f64 = 1.0;

/// ⭐ **测试音回调的状态**（T-FIX-71）：构造期把相位步长与总帧数算好，
pub struct TestToneState {
    /// 当前相位（弧度，恒在 `[0, 2π)` 内回绕，长时间运行不丢精度）。
    phase: f64,
    /// 每帧的相位增量（构造期由频率/采样率算出）。
    phase_step: f64,
    /// 峰值振幅（线性的，由 [`TEST_TONE_LEVEL_DBFS`] 换算）。
    amplitude: f32,
    /// 已经发出的帧数（声道交错计数以**帧**为单位，⛔ 不是样本数）。
    frames_done: u64,
    /// 测试音的总帧数（[`TEST_TONE_SECONDS`] × 采样率，取整）。
    total_frames: u64,
}

impl TestToneState {
    /// 按设备采样率构造（通道数不进状态：每帧各声道写**同一个**样本值，
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1);
        Self {
            phase: 0.0,
            phase_step: 2.0 * core::f64::consts::PI * TEST_TONE_FREQ_HZ / f64::from(sample_rate),
            amplitude: libm::pow(10.0, TEST_TONE_LEVEL_DBFS / 20.0) as f32,
            frames_done: 0,
            total_frames: (TEST_TONE_SECONDS * f64::from(sample_rate)).round() as u64,
        }
    }

    /// 已发出的帧数（控制面/判据读：判断测试音是否已播完）。
    #[must_use]
    pub const fn frames_done(&self) -> u64 {
        self.frames_done
    }

    /// 测试音的总帧数（播完 = `frames_done() >= total_frames()`）。
    #[must_use]
    pub const fn total_frames(&self) -> u64 {
        self.total_frames
    }
}

/// ⭐ **测试音配置选择**（T-FIX-2004537）：默认配置不是 `f32` 时，从
#[cfg(not(windows))]
fn select_test_tone_config(
    default_config: &SupportedStreamConfig,
    supported: &[SupportedStreamConfigRange],
) -> Result<SupportedStreamConfig, DeviceError> {
    if default_config.sample_format() == SampleFormat::F32 && default_config.sample_rate() > 0 {
        return Ok(*default_config);
    }

    let f32_ranges: Vec<SupportedStreamConfigRange> = supported
        .iter()
        .copied()
        .filter(|range| range.sample_format() == SampleFormat::F32 && range.max_sample_rate() > 0)
        .collect();
    let first = some_or_return!(
        f32_ranges.first().copied(),
        Err(DeviceError::UnsupportedSampleFormat {
            format: default_config.sample_format(),
        })
    );

    let preferred_rate = default_config.sample_rate().max(1);
    let preferred_channels = default_config.channels();

    for range in &f32_ranges {
        if range.channels() == preferred_channels
            && let Some(config) = range.try_with_sample_rate(preferred_rate)
        {
            return Ok(config);
        }
    }

    for range in &f32_ranges {
        if let Some(config) = range.try_with_sample_rate(preferred_rate) {
            return Ok(config);
        }
    }

    if let Some(range) = f32_ranges
        .iter()
        .find(|range| range.channels() == preferred_channels)
    {
        return Ok(range.with_max_sample_rate());
    }

    Ok(first.with_max_sample_rate())
}

/// ⭐ **测试音回调体**（T-FIX-71）：与 [`render_callback`] 同款理由抽成
pub fn test_tone_callback(state: &mut TestToneState, data: &mut [f32], channels: u16) {
    let channels = usize::from(channels.max(1));
    let remaining = state.total_frames.saturating_sub(state.frames_done);
    if remaining == 0 {
        for frame in data.chunks_exact_mut(channels) {
            state.frames_done += 1;
            frame.fill(0.0);
        }
        return;
    }
    let step_cos = libm::cos(state.phase_step);
    let step_sin = libm::sin(state.phase_step);
    let mut cos_p = libm::cos(state.phase);
    let mut sin_p = libm::sin(state.phase);
    let mut active_frames = 0u64;
    for frame in data.chunks_exact_mut(channels) {
        let value = if state.frames_done < state.total_frames {
            let value = state.amplitude * sin_p as f32;
            let next_cos = cos_p * step_cos - sin_p * step_sin;
            let next_sin = sin_p * step_cos + cos_p * step_sin;
            cos_p = next_cos;
            sin_p = next_sin;
            active_frames += 1;
            value
        } else {
            0.0
        };
        state.frames_done += 1;
        frame.fill(value);
    }
    if active_frames > 0 {
        state.phase =
            (state.phase + state.phase_step * active_frames as f64) % (2.0 * core::f64::consts::PI);
    }
}

/// 已打开的**测试音**流句柄（T-FIX-71）：持有它 = 测试音流在场；
pub struct TestToneHandle {
    /// 与输出/输入句柄同一形态：流长在后端线程上，句柄只发命令。
    hosted: HostedStream,
    device_name: String,
    sample_rate: u32,
    channels: u16,
    backend_errors: Arc<BackendErrorLog>,
}

impl TestToneHandle {
    /// 实际打开的设备显示名（控制面回显"在哪台设备上播"）。
    #[must_use]
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// 实际打开流的采样率（Windows 取设备混音格式；非 Windows 取选中的 `f32` 配置）。
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 实际打开流的通道数（Windows 取设备混音格式；非 Windows 取选中的 `f32` 配置）。
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 本流累计的后端错误数（与 [`OutputStreamHandle::backend_errors`] 同口径）。
    #[must_use]
    pub fn backend_errors(&self) -> u64 {
        self.backend_errors.counts().total()
    }

    /// 开始播放（流打开时是暂停的，必须显式 `play`，与其它句柄同口径）。
    pub fn play(&self) -> Result<(), DeviceError> {
        self.backend_errors.begin_run();
        self.hosted.play()
    }
}

/// ⭐ **在指定（或默认）输出设备上打开一条测试音流**（T-FIX-71，Logic 口径
pub fn play_test_tone(device_name: Option<&str>) -> Result<TestToneHandle, DeviceError> {
    let device_name = device_name.map(str::to_owned);
    let (commands_tx, commands_rx) = std::sync::mpsc::channel();
    let info = backend::dispatch(move || -> Result<TestToneInfo, DeviceError> {
        let opened = open_test_tone_on_backend(device_name.as_deref())?;
        backend::register_session(
            opened.stream,
            commands_rx,
            Arc::clone(&opened.info.backend_errors),
        );
        Ok(opened.info)
    })
    .ok_or_else(|| DeviceError::OwnerThread {
        reason: "音频后端线程不在（起不来 / 公寓绑不上 / 已退出）".to_owned(),
    })??;

    Ok(TestToneHandle {
        hosted: HostedStream {
            commands: commands_tx,
        },
        device_name: info.device_name,
        sample_rate: info.sample_rate,
        channels: info.channels,
        backend_errors: info.backend_errors,
    })
}

/// 测试音流在后端线程上建好之后的读数。
struct TestToneInfo {
    device_name: String,
    sample_rate: u32,
    channels: u16,
    backend_errors: Arc<BackendErrorLog>,
}

/// 测试音流 + 读数。
struct OpenedTestTone {
    stream: Hosted,
    info: TestToneInfo,
}

/// [`play_test_tone`] 的本体：只在后端线程上执行 —— **Windows**（自研 WASAPI，T-FIX-409）。
#[cfg(windows)]
fn open_test_tone_on_backend(device_name: Option<&str>) -> Result<OpenedTestTone, DeviceError> {
    let target = wasapi_output::probe(device_name)?;
    let sample_rate = target.sample_rate;
    let channels = target.channels;
    let backend_errors = Arc::new(BackendErrorLog::new());
    let mut state = TestToneState::new(sample_rate);
    let fill: wasapi_output::Fill = Box::new(move |data: &mut [f32], channels: u16, _gap: u64| {
        test_tone_callback(&mut state, data, channels);
    });
    let info = TestToneInfo {
        device_name: target.device_name.clone(),
        sample_rate,
        channels,
        backend_errors: Arc::clone(&backend_errors),
    };
    let stream = wasapi_output::open(target, fill, backend_errors)?;
    Ok(OpenedTestTone {
        stream: Hosted::Wasapi(stream),
        info,
    })
}

/// [`play_test_tone`] 的本体：只在后端线程上执行（**非 Windows** 的 cpal 腿）。
#[cfg(not(windows))]
fn open_test_tone_on_backend(device_name: Option<&str>) -> Result<OpenedTestTone, DeviceError> {
    let host = cpal::default_host();
    let device: Device = select_output_device(&host, device_name)?;
    let device_name = device.to_string();
    let default_config = device.default_output_config()?;
    let config = if default_config.sample_format() == SampleFormat::F32
        && default_config.sample_rate() > 0
    {
        default_config
    } else {
        let supported: Vec<SupportedStreamConfigRange> =
            device.supported_output_configs()?.collect();
        select_test_tone_config(&default_config, &supported)?
    };
    let stream_config = StreamConfig {
        channels: config.channels(),
        sample_rate: config.sample_rate(),
        buffer_size: BufferSize::Default,
    };
    let channels = config.channels();
    let backend_errors = Arc::new(BackendErrorLog::new());
    let error_counter = Arc::clone(&backend_errors);
    let mut state = TestToneState::new(config.sample_rate());
    let stream = device.build_output_stream::<f32, _, _>(
        stream_config,
        move |data: &mut [f32], _info: &cpal::OutputCallbackInfo| {
            test_tone_callback(&mut state, data, channels);
        },
        move |error: cpal::Error| {
            error_counter.record(&error);
        },
        Some(STREAM_OPEN_TIMEOUT),
    )?;
    Ok(OpenedTestTone {
        stream: Hosted::Cpal(stream),
        info: TestToneInfo {
            device_name,
            sample_rate: config.sample_rate(),
            channels,
            backend_errors,
        },
    })
}

/// 不打开任何真实设备的宿主：用**同一份** [`EngineRuntime`] 在内存里推进渲染。
pub struct NullBackend {
    runtime: EngineRuntime,
    negotiated: NegotiatedConfig,
    interleaved: Box<[f32]>,
    frames_rendered: u64,
}

impl NullBackend {
    /// 组装一个无设备宿主。
    #[must_use]
    pub fn new(runtime: EngineRuntime, negotiated: NegotiatedConfig) -> Self {
        let channels = usize::from(negotiated.channels.max(1));
        Self {
            runtime,
            negotiated,
            interleaved: vec![0.0; DEFAULT_BLOCK_FRAMES * channels].into_boxed_slice(),
            frames_rendered: 0,
        }
    }

    /// 用默认协商结果组装（CI 上无需任何设备信息）。
    #[must_use]
    pub fn with_default_config(runtime: EngineRuntime) -> Self {
        let config = EngineConfig::default();
        Self::new(
            runtime,
            NegotiatedConfig {
                channels: config.channels,
                sample_rate: config.sample_rate,
                source_rate: config.sample_rate,
                buffer_size: BufferSize::Fixed(config.block_frames),
                sample_format: SampleFormat::F32,
                share_mode: ShareMode::Shared,
                fixed_block_accepted: true,
            },
        )
    }

    /// 协商结果。
    #[must_use]
    pub const fn negotiated(&self) -> &NegotiatedConfig {
        &self.negotiated
    }

    /// 渲染驱动（只读）。
    #[must_use]
    pub const fn runtime(&self) -> &EngineRuntime {
        &self.runtime
    }

    /// 渲染驱动（可变；用于测试里发布快照之后继续推进）。
    pub fn runtime_mut(&mut self) -> &mut EngineRuntime {
        &mut self.runtime
    }

    /// 累计推进的帧数。
    #[must_use]
    pub const fn frames_rendered(&self) -> u64 {
        self.frames_rendered
    }

    /// 最近一个量子的输出（用于断言"确实写进了缓冲"）。
    #[must_use]
    pub fn last_block(&self) -> &crate::block::AudioBlock<DEFAULT_BLOCK_FRAMES> {
        self.runtime.last_block()
    }

    /// 推进 `frames` 帧（按 128 帧量子切分，与真实回调同路径）。
    pub fn render(&mut self, frames: usize) -> EngineStats {
        let channels = usize::from(self.negotiated.channels.max(1));
        let mut remaining = frames;
        while remaining > 0 {
            let quantum = remaining.min(DEFAULT_BLOCK_FRAMES);
            let samples = quantum * channels;
            debug_assert!(
                samples <= self.interleaved.len(),
                "NullBackend 交错暂存容量应按协商通道数增长：samples={samples} len={}",
                self.interleaved.len()
            );
            render_callback(
                &mut self.runtime,
                &mut self.interleaved[..samples],
                self.negotiated.channels,
            );
            self.frames_rendered = self.frames_rendered.saturating_add(quantum as u64);
            remaining -= quantum;
        }
        self.runtime.stats()
    }
}

impl std::fmt::Debug for NullBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NullBackend")
            .field("negotiated", &self.negotiated)
            .field("frames_rendered", &self.frames_rendered)
            .field("stats", &self.runtime.stats())
            .finish()
    }
}

#[cfg(test)]
mod callback_gap_tests {
    use super::callback_gap_frames_for;
    use std::time::Duration;

    /// 48 kHz、期望周期 480 帧（10 ms）下，墙钟抖动/设备时钟漂移造成的
    /// 小幅超期（≤ 半个周期）不是欠载，不得计数（T-FIX-2016817：
    /// 空工程 UI 操作期间计数从 348 涨到 14951）。
    #[test]
    fn jitter_and_drift_within_half_period_are_not_xruns() {
        // 正好一个周期、超 1 帧、超 10%（漂移）、超半个周期整：都不记。
        for elapsed_us in [10_000_u64, 10_021, 11_000, 15_000] {
            assert_eq!(
                callback_gap_frames_for(Some(Duration::from_micros(elapsed_us)), 480, 48_000),
                0,
                "elapsed {elapsed_us}us within 1.5 periods must not count as xrun"
            );
        }
    }

    /// 超过 1.5 个期望周期 = 真的错过回调截止期：记跳跃帧数（超出期望的部分）。
    #[test]
    fn missed_deadline_beyond_half_period_counts() {
        // 25 ms = 1200 帧，期望 480 ⇒ 跳跃 720 帧。
        assert_eq!(
            callback_gap_frames_for(Some(Duration::from_millis(25)), 480, 48_000),
            720
        );
        // 刚过 1.5 周期：721 帧 ⇒ 跳跃 241 帧。
        assert_eq!(
            callback_gap_frames_for(Some(Duration::from_nanos(15_020_834)), 480, 48_000),
            241
        );
    }

    #[test]
    fn degenerate_inputs_are_zero() {
        assert_eq!(callback_gap_frames_for(None, 480, 48_000), 0);
        assert_eq!(
            callback_gap_frames_for(Some(Duration::from_secs(1)), 0, 48_000),
            0
        );
        assert_eq!(
            callback_gap_frames_for(Some(Duration::from_secs(1)), 480, 0),
            0
        );
    }
}

#[cfg(test)]
mod share_mode_default_tests {
    use super::*;

    /// 审计 081 F2：默认必须是共享模式。后端没有独占 API，默认写成
    /// `PreferExclusive` 时应用会在协商里「争取独占」却永远拿不到，手册里的
    /// 「协商恒为共享」也就成了对不上代码的说法。
    #[test]
    fn share_mode_defaults_to_shared() {
        assert_eq!(ShareMode::default(), ShareMode::Shared);
    }

    /// 两条引擎配置构造路径都吃默认值，所以默认值就是应用的实际请求。
    #[test]
    fn engine_config_defaults_are_shared() {
        assert_eq!(EngineConfig::default().share_mode, ShareMode::Shared);
    }
}

#[cfg(test)]
mod rt_panic_firewall_tests {
    use super::*;

    #[test]
    fn rt_panic_firewall_catches_unwind_and_silences_output_buffer() {
        let before = rt_callback_panic_count();
        let mut buf = [0.75_f32; 64];
        let ok = guard_rt_callback(&mut buf, |out| {
            out[0] = 1.0;
            panic!("simulated RT boundary panic");
        });
        assert!(!ok, "panicking RT callback must report fault");
        assert!(
            buf.iter().all(|&s| s == 0.0),
            "output buffer must be silenced after caught RT panic"
        );
        assert!(
            rt_callback_panic_count() > before,
            "RT panic counter must increment on fault"
        );
    }
}

#[cfg(test)]
mod device_rate_override_tests {
    use super::*;

    fn range(channels: u16, min: u32, max: u32) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            min,
            max,
            SupportedBufferSize::Unknown,
            SampleFormat::F32,
        )
    }

    /// T-FIX-2019892 F1：覆盖≠工程率且设备接受覆盖率时，协商结果必须
    /// 保留工程率为转换源率（转换器存在、比例工程率→设备率），不得把
    /// 覆盖率当源率而无转换直通。
    #[test]
    fn override_keeps_project_rate_as_conversion_source() {
        let want = EngineConfig {
            sample_rate: 48_000,
            device_sample_rate: Some(96_000),
            ..EngineConfig::default()
        };
        let got = negotiate(&[range(2, 44_100, 192_000)], &want).expect("覆盖率可协商");
        assert_eq!(got.sample_rate, 96_000, "设备流跑覆盖率");
        assert_eq!(got.source_rate, 48_000, "转换源率恒为工程率");
        assert!(got.resampling(), "覆盖≠工程率必须实时转换");
    }

    /// 设备回退标准率时，转换比例仍是工程率→设备率，不带覆盖因子。
    #[test]
    fn override_fallback_ratio_uses_project_rate() {
        let want = EngineConfig {
            sample_rate: 48_000,
            device_sample_rate: Some(96_000),
            ..EngineConfig::default()
        };
        let got = negotiate(&[range(2, 44_100, 44_100)], &want).expect("回退标准率");
        assert_eq!(got.sample_rate, 44_100);
        assert_eq!(got.source_rate, 48_000, "回退时源率仍是工程率");
        assert!(got.resampling());
    }

    /// 无覆盖路径不回归：目标率=工程率，等率无转换。
    #[test]
    fn no_override_requests_project_rate() {
        let want = EngineConfig {
            sample_rate: 48_000,
            device_sample_rate: None,
            ..EngineConfig::default()
        };
        assert_eq!(want.requested_device_rate(), 48_000);
        let got = negotiate(&[range(2, 44_100, 192_000)], &want).expect("工程率可协商");
        assert_eq!(got.sample_rate, 48_000);
        assert_eq!(got.source_rate, 48_000);
        assert!(!got.resampling());
    }
}

#[cfg(test)]
mod input_format_fallback_tests {
    use super::*;

    fn range_fmt(
        channels: u16,
        min: u32,
        max: u32,
        format: SampleFormat,
    ) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(channels, min, max, SupportedBufferSize::Unknown, format)
    }

    /// T-FIX-2019920 F1 红对照：只报 i16 44100/2ch 的麦克风（工程 48000）
    /// 此前 `UnsupportedSampleFormat` 打不开；现在协商落 i16/44100 并标记重采样。
    #[test]
    fn input_negotiation_accepts_i16_only_44100_device() {
        let want = EngineConfig {
            sample_rate: 48_000,
            channels: 2,
            ..EngineConfig::default()
        };
        let supported = [range_fmt(2, 44_100, 44_100, SampleFormat::I16)];
        let got = negotiate_input(&supported, &want).expect("i16-only 输入必须可协商");
        assert_eq!(got.sample_format, SampleFormat::I16);
        assert_eq!(got.sample_rate, 44_100);
        assert_eq!(got.source_rate, 48_000);
        assert!(got.resampling(), "44100 设备率须重采样到工程率");
    }

    /// 输出侧口径不变：非 f32-only 仍响亮拒绝（建流恒 f32）。
    #[test]
    fn output_negotiation_still_rejects_non_f32_only() {
        let want = EngineConfig::default();
        let supported = [range_fmt(2, 44_100, 44_100, SampleFormat::I16)];
        assert!(matches!(
            negotiate(&supported, &want),
            Err(DeviceError::UnsupportedSampleFormat { .. })
        ));
    }

    /// 候选表：协商首选第一、设备默认（mix）格式第二、去重且封顶。
    #[test]
    fn input_candidates_put_negotiated_then_default_and_dedupe() {
        let want = EngineConfig {
            sample_rate: 48_000,
            channels: 2,
            ..EngineConfig::default()
        };
        let supported = [
            range_fmt(2, 48_000, 48_000, SampleFormat::F32),
            range_fmt(2, 44_100, 44_100, SampleFormat::I16),
            range_fmt(2, 44_100, 44_100, SampleFormat::I16),
        ];
        let candidates =
            input_open_candidates(&supported, Some((2, 44_100, SampleFormat::I16)), &want);
        assert_eq!(candidates[0].sample_format, SampleFormat::F32);
        assert_eq!(candidates[0].sample_rate, 48_000);
        assert_eq!(candidates[1].sample_format, SampleFormat::I16);
        assert_eq!(candidates[1].sample_rate, 44_100);
        assert_eq!(candidates.len(), 2, "重复范围不得重复试");
    }
}
