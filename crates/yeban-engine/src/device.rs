//! cpal 声卡宿主、配置协商与 `NullBackend`。[ARCH-TOP-002, ROAD-M2-001, ARCH-PDC-002]
//!
//! ## 三条硬要求
//!
//! 1. **失败要给明确错误，绝不 panic**：设备不存在、采样率不支持、格式不是 `f32`、
//!    要求独占模式 —— 全部走 [`DeviceError`]；
//! 2. **回调内零分配、零锁、零阻塞 I/O、零日志** [AGENTS.md §2 红线 7]：
//!    数据回调只调用 [`crate::rt::EngineRuntime::process_quantum`]；
//!    错误回调只做一次原子自增（**不打印** —— 打印是阻塞式系统调用）；
//!
//!    回调体被抽成**具名函数** [`render_callback`]（它只有一行），因此"回调里到底做了
//!    什么"成了**可被执行的对象**：`build_output_stream` 的闭包与
//!    `crates/yeban-engine/tests/rt_zero_alloc.rs` 的判据 ⑳ 调用**同一个**
//!    [`render_callback`] ⇒ 往回调体里加任何工作（分配 / 锁 / I/O / 日志）都会让那条
//!    判据的四元组变红。⚠ 覆盖边界：判据 ⑳ 覆盖的是**回调体**；cpal 的**闭包/流**
//!    （`build_output_stream` → `play` → 真回调线程）仍然**未覆盖**（需要一台有声卡的
//!    机器，见 `rt_zero_alloc.rs` 的覆盖边界登记）。
//!
//!    ⭐ **T-FIX-72 的异率回调**：设备率 ≠ 工程率时，闭包改持
//!    [`ConvertedOutput`]、回调体是 [`render_callback_converted`] —— 渲染仍只走
//!    [`render_callback`]，外面套一层**预分配**的流式采样率转换
//!    （[`crate::resample::RateConverter`]，构造期分配、推进期零分配）。
//!    判据 ㊻ 以与 ⑳ 完全相同的口径钉住这条回调体；⑳ 本身一字未动。
//! 3. **真实设备路径必须能在不打开设备的前提下被编译与单测覆盖**：
//!    配置协商被抽成纯函数 [`negotiate`]（输入是 `&[SupportedStreamConfigRange]`，
//!    可以用 `SupportedStreamConfigRange::new` 手工构造），因此 CI 上无声卡也能测；
//!    [`NullBackend`] 则用同一份 [`EngineRuntime`] 在内存里驱动渲染。
//!
//! ## 与规范的两处**明确缺口**（见 `docs/ledger/engine-rt-notes.md` §4）
//!
//! - **[ROAD-M2-001] 实时线程优先级已实现**（2026-11-24，T-FIX-93 第 1 项）：
//!   [`crate::rt_priority`] —— Linux `sched_setscheduler` / macOS
//!   `thread_policy_set(THREAD_TIME_CONSTRAINT_POLICY)`，结构化响亮失败；
//!   `libc` 依赖经管理侧 T-FIX-93 裁决准许（解锁 `engine-rt-notes.md` §5.2 N3）。
//!   cpal 0.18 的 `realtime` feature 只覆盖
//!   WASAPI / AAudio / PipeWire / JACK（`src/host/{wasapi,aaudio,pipewire,jack}/`），
//!   macOS CoreAudio 与 Linux-ALSA 路径由本模块接管。
//!   **线程覆盖边界**：cpal 自有回调线程无注入钩子，由宿主在自有线程上显式调用，
//!   详见 [`crate::rt_priority`] 模块文档。
//! - **独占模式**：cpal 0.18 没有 WASAPI Exclusive 的 API（规范 §3.1 提到要用
//!   `wasapi` crate 实现）。[`ShareMode::PreferExclusive`] 会降级为共享并如实记录，
//!   [`ShareMode::RequireExclusive`] 返回 [`DeviceError::ExclusiveModeUnsupported`] ——
//!   宁可明确失败，也不假装独占成功。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Device, Host, SampleFormat, StreamConfig, SupportedBufferSize,
    SupportedStreamConfigRange,
};
// CI 的 windows 腿：唯一用到 `SupportedStreamConfig` 的生产/测试代码都在
// `#[cfg(not(windows))]` 之下（select_test_tone_config 与三条测试），
// Windows 非测试构建里这个 import 未被使用 ⇒ clippy -D warnings 报红。
// 按平台 cfg 收窄 import（⛔ 不用全局 allow 掩盖；非 Windows 路径不受影响）。
#[cfg(not(windows))]
use cpal::SupportedStreamConfig;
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
///
/// 固定缓冲 + 原子字节 ⇒ 错误回调内**零分配**（红线 7）。已知的 cpal 消息都是短的
/// ASCII（例如 `"Device disconnected"`）；超长消息按此上限截断。
pub const BACKEND_ERROR_MESSAGE_MAX: usize = 96;

/// cpal `ErrorKind` 的**稳定编号**（0 = 未知/未来新增的变体）。
///
/// 编号只在本 crate 的读数里使用；`name` 才是给人看的字面量。
#[must_use]
pub const fn backend_error_kind_code(kind: cpal::ErrorKind) -> u8 {
    // `ErrorKind` 是 `#[non_exhaustive]` ⇒ 必须留通配臂。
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
///
/// 三类：`DeviceChanged`(2, 系统默认端点变了)、`DeviceNotAvailable`(3, 设备消失)、
/// `StreamInvalidated`(9, 流被后端作废)。它们与 `XRun`(12) 这种"抖动一下还能继续"
/// 的错误**性质不同**：出现后这条流**永久**不再产出正确的音频，只能重建。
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
    ///
    /// 携带两个 `Display` 形式的设备标识（`"wasapi:{...}"`），给日志与回执读数用。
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
    ///
    /// ⛔ 不把"读不出来"当成"没问题"：调用方据此**不重建**，但也**不重置**自己的
    /// 失败计数（否则一个反复消失又读不出来的设备会让退避永远归零）。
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
    ///
    /// 输出侧沿用不带方向的 [`Self::machine_line`]（既有日志解析一位不动）；输入侧的
    /// 看护与输出侧**同一条**流里跑，不带方向就分不清是谁的端点 —— 因此这里只加一个
    /// 键，其余键名与取值口径逐字相同。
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
///
/// 与 `backend_error_message_token` 的差别：那个把非 `[A-Za-z0-9_.:-]` 的字节一律换成
/// `_`（`BACKEND-ERRORS` 的既有契约，⛔ 不动）；这一份只压平空白 —— 设备名与错误消息
/// 大量是中文（`"扬声器 (2- Clouddesk Audio Driver)"`、`"没有可用的默认输出设备"`），
/// 全压成下划线等于把最有用的信息删掉。仍然是"值里没有空白"，`split_whitespace` 照旧安全。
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
///
/// "流自己报失效"这一条与后端无关，调用方已经提前判掉；留在这里的只有两件必须读
/// 后端的读数：默认端点换了没、点名设备还在不在。
#[must_use]
/// [`OutputStreamHandle::poll_endpoint`] 的本体：只在后端线程上执行。
///
/// Windows 上走自研枚举器（[`wasapi_output::poll_endpoint`]）：读数必须与**打开那条流**
/// 用的是同一套 id 与同一份"什么算失效"的口径，而 cpal 的枚举器在本票之后已经不参与
/// 输出腿了。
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

    // 点名设备：还在不在输出清单里（按 id 比，不按名字比 —— 名字会重）。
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
        // 打开时也没拿到 id ⇒ 无从判定，宁可报 Unknown 也不谎报 DeviceGone。
        None => true,
    };
    classify_endpoint(opened_id, false, None, present, None)
}

/// [`InputStreamHandle::poll_endpoint`] 里**碰后端**的那一半：只在后端线程上执行。
///
/// ⚠ 输入腿**始终**走 cpal（[`open_input_on_backend`] 在所有平台上都是它），所以这里
/// 不需要像输出侧那样分 `wasapi_output` / cpal 两条腿 —— 读数必须与**打开那条流**的
/// 枚举器同源，否则"设备还在不在"会因为两套 id 口径而误判。
fn poll_input_endpoint_here(opened_id: Option<&str>, opened_default: bool) -> EndpointHealth {
    let host = cpal::default_host();
    if opened_default {
        let current = host
            .default_input_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        return classify_endpoint(opened_id, true, current.as_deref(), true, None);
    }

    // 点名设备：还在不在**输入**清单里（按 id 比，不按名字比 —— 名字会重）。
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
        // 打开时也没拿到 id ⇒ 无从判定，宁可报 Unknown 也不谎报 DeviceGone。
        None => true,
    };
    classify_endpoint(opened_id, false, None, present, None)
}

/// 捕获流的端点健康读数（[`InputStreamHandle::poll_endpoint`] 的**唯一实现**）。
///
/// 判定顺序与输出侧 [`OutputStreamHandle::poll_endpoint`] **逐条相同**：
///
/// 1. 流自己报的端点失效（[`is_endpoint_loss_kind`]：`DeviceChanged` /
///    `DeviceNotAvailable` / `StreamInvalidated`）⇒ 直接判失效，⛔ 不再枚举设备；
/// 2. 打开时是默认设备 ⇒ 比当前默认端点的 id；
/// 3. 点名设备 ⇒ 看它还在不在输入清单里。
///
/// ⚠ `XRun`(12) 这种"抖动一下还能继续"的错误**不算**端点失效（与输出侧同一张表）；
/// 但它也不保证流还能继续 —— "帧不再增长"由调用方的帧看护另判
/// （见 `crates/yeban-app/src/record_device.rs` 的捕获看护）。
///
/// 枚举设备有分配，且必须走后端线程（同公寓）⇒ **只在控制面/录音工作线程上按低频调**。
#[must_use]
pub fn input_endpoint_health(
    backend_errors: &BackendErrorLog,
    opened_id: Option<&str>,
    opened_default: bool,
) -> EndpointHealth {
    let (lost, lost_kind) = backend_errors.endpoint_losses();
    // 同输出侧：`lost > 0` 但种类编号还是 0 不可能发生，这里把编号也当判据。
    let lost_kind = (lost > 0 && lost_kind != 0).then_some(lost_kind);
    if lost_kind.is_some() {
        return classify_endpoint(opened_id, opened_default, None, true, lost_kind);
    }
    let opened_id = opened_id.map(str::to_owned);
    backend::dispatch(move || poll_input_endpoint_here(opened_id.as_deref(), opened_default))
        // 后端线程不在 ⇒ 读不出来，按 Unknown 处理（⛔ 不当成 Ok）。
        .unwrap_or(EndpointHealth::Unknown)
}

/// 捕获流端点健康的**可分离探针**（T-FIX-538）。
///
/// ## 为什么需要它（⛔ 不是包装癖）
///
/// 录音源（`DeviceInputSource`）在**持有句柄的同时**还要反复问"端点还在不在"。
/// 探针只克隆三样**值**（错误日志的 `Arc`、打开时的设备 id、是不是默认设备），
/// 于是"读健康"与"持句柄"在所有权上解耦；判定逻辑仍只有
/// [`input_endpoint_health`] **一份** ⇒ ⛔ 不会与 [`InputStreamHandle::poll_endpoint`]
/// 漂移（那正是"同类情形两处政策不同"的形态）。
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
///
/// 入参全部是"打开时记下的"与"此刻读到的"，本函数只做比较：
///
/// | `lost_kind` | 结论 |
/// | --- | --- |
/// | `Some(k)` | `Invalidated { k }` —— 流自己已经作废，别的读数都不必再看 |
/// | `None` + 打开的是默认设备 + 当前默认不同 | `DefaultChanged` |
/// | `None` + 当前默认读不到 | `Unknown` |
/// | `None` + 点名设备不在列表里 | `DeviceGone` |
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
            // 默认端点此刻读不出来（host 掉线 / 设备不报 id）⇒ 不猜。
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
///
/// ⚠ 口径：阶段由**回调实际执行的时刻**决定（[`BackendErrorLog::begin_stop`] 之后
/// 到达的回调记入 `stop`）。边界附近已在飞行中的事件可能被归到 stop —— 这是
/// "两档读数"的自洽代价，登记在 `#147`；它**不会**改变 `total()`。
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
    ///
    /// 设计约束：
    ///
    /// - 独立于 `BENCH` 行 ⇒ 不改变 `BENCH` 的任何键、键序、行长（`latency.rs` 的
    ///   严格解析器与既有指纹判据因此一位不变）；
    /// - `first_message` 只保留 `[A-Za-z0-9_.:-]`，其余字节换成 `_` ⇒ 值里没有空白，
    ///   可以被 `split_whitespace` 安全解析；没有错误时两项都是字面 `none`。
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
///
/// 为什么分两档：`measure_latency --loopback` 实测"每方向恰好 1 次"（`#147`），
/// 而**关闭/暂停阶段**的错误与**运行期**的真 XRun 是两种不同的事实。旧口径把它们
/// 混成一个数，于是"1"既可能是真错误、也可能是关流副作用，读不出来是哪一种。
///
/// 实时约束：`record` 只做原子操作与固定缓冲拷贝 —— 零分配、零锁、零 I/O [红线 7]。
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
    /// `StreamInvalidated`，即编号 2 / 3 / 9）。T-FIX-225。
    ///
    /// 为什么要单独一个计数：`first_kind` 只记住**首条**错误的种类，而首条常常是
    /// 无害的 `XRun`（编号 12）—— 拿它判"端点还在不在"会把后面真正的失效吞掉。
    /// 这一档只数会让流**失去意义**的那三种，因此"是否该重建流"可以只问它。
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
    ///
    /// ⛔ 不打印、不分配、不加锁。
    pub fn record(&self, error: &cpal::Error) {
        if self.stopping.load(Ordering::Acquire) {
            self.stop.fetch_add(1, Ordering::Relaxed);
        } else {
            self.runtime.fetch_add(1, Ordering::Relaxed);
        }
        let kind = backend_error_kind_code(error.kind());
        // T-FIX-225：端点失效类单独记一档（同样零分配：两次原子操作）。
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
            // Release 配对 counts() 的 Acquire load：所有 first_* 字段写完后再发布就绪标志。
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
    /// 成功之后调用。
    ///
    /// 为什么必须清：界面侧 1 Hz 看护读的就是 [`Self::endpoint_losses`]。若不清，
    /// 一条已经重建好、正在出声的流会被判成 `Invalidated`，于是看护每秒再换一次流
    /// —— 重建反倒成了抖动源。⚠ 只清这一档：`runtime` / `stop` 的累计次数是
    /// "这条流出过多少事"的事实，⛔ 不清（清了就等于改写历史）。
    pub fn clear_endpoint_loss(&self) {
        // 先清种类再清次数：读者是"先读次数、后读种类"，且以 `lost > 0` 为前提，
        // 这个顺序只会让中间态读成"还没失效"，⛔ 不会读出"失效但种类未知"。
        self.endpoint_lost_kind.store(0, Ordering::Release);
        self.endpoint_lost.store(0, Ordering::Release);
    }

    /// **端点失效**读数的 `(次数, 首条种类编号)`（T-FIX-225）。
    ///
    /// 只数会让这条流失去意义的三类：`DeviceChanged`(2) / `DeviceNotAvailable`(3) /
    /// `StreamInvalidated`(9)。控制面拿它判"要不要重建流"；实时路径只写不算。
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShareMode {
    /// 共享模式（OS 混音器参与）。所有平台都支持。
    Shared,
    /// **尽力而为**地争取独占模式；不支持时静默降级为共享。
    #[default]
    PreferExclusive,
    /// **要求**独占模式；不支持时返回 [`DeviceError::ExclusiveModeUnsupported`]。
    ///
    /// cpal 0.18 没有独占 API，因此当前实现下这个选项**总是**失败 —— 这是有意为之：
    /// 规范要求"失败给出明确错误而不是 panic"。
    RequireExclusive,
}

/// 引擎想要的音频配置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineConfig {
    /// 目标采样率 (Hz)。
    pub sample_rate: u32,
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
            sample_rate: 48_000,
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
            block_frames: project.audio_config.block_size.frames(),
            channels: 2,
            share_mode: ShareMode::default(),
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
    /// 请求率（工程率）。与 [`Self::sample_rate`] 不同 ⇒ 实时通路在设备腿做
    /// **采样率转换**（[`crate::resample::RateConverter`]，T-FIX-72），
    /// 见 [`Self::resampling`]。
    pub source_rate: u32,
    /// 请求的缓冲帧数（`BufferSize::Fixed` —— 由后端决定是否尊重）。
    pub buffer_size: BufferSize,
    /// 实际采样格式（当前只支持 `f32`）。
    pub sample_format: SampleFormat,
    /// **实际**共享模式：当前实现恒为 [`ShareMode::Shared`]（见模块文档的缺口说明）。
    pub share_mode: ShareMode,
    /// 目标块长是否被后端接受（`false` 表示后端只会用默认缓冲大小，
    /// 此时引擎内部仍以 128 帧为渲染量子，只是回调长度可能不同）。
    pub fixed_block_accepted: bool,
}

impl NegotiatedConfig {
    /// ⭐ 本次打开是否需要**采样率转换**：设备流的率（[`Self::sample_rate`]）
    /// 与引擎侧的率（[`Self::source_rate`]）不同 ⇒ 输出腿在回调里转换、
    /// 输入腿在录音抽取侧转换（T-FIX-72）。相等 ⇒ 逐位直通，现行为一字不变。
    #[must_use]
    pub const fn resampling(&self) -> bool {
        self.source_rate != self.sample_rate
    }

    /// ⭐ 缓冲模式的人读描述（T-FIX-71，控制面/状态行用）：固定缓冲 ⇒
    /// `固定 N 帧`；后端默认 ⇒ `后端默认`。放在引擎侧是因为 `buffer_size`
    /// 的类型是 cpal 的 —— 应用层（`yeban-app`）⛔ 不裸用 cpal 类型（D19），
    /// 它只读这一句现成的描述。
    #[must_use]
    pub fn buffer_label(&self) -> String {
        match self.buffer_size {
            BufferSize::Fixed(frames) => format!("固定 {frames} 帧"),
            BufferSize::Default => "后端默认".to_owned(),
        }
    }

    /// ⭐ **名义**单向延迟（毫秒）：固定缓冲帧数 ÷ 设备采样率。
    ///
    /// ⚠ 这是**名义值**（只算缓冲这一段），⛔ 不是实测往返延迟 —— 实测要走
    /// `latency.rs` 的回环测量。后端默认缓冲 ⇒ 帧数未知 ⇒ `None`
    /// （⛔ 不编一个数字出来）。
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
    ///
    /// ⚠ 与 [`DeviceError::NoDefaultOutputDevice`] **分开**：把"没有输入设备"报成 output
    /// 是**错的话**，会把调用方引到错误的排查方向。
    #[error("no default input device available")]
    NoDefaultInputDevice,

    /// ⭐ 用户**按名指定**的输出设备不在场（T-FIX-71，音频设置线）：
    /// 枚举到的输出设备里没有这个显示名（设备被拔掉 / 改名 / 驱动未就绪）。
    ///
    /// ⚠ 与 [`DeviceError::NoDefaultOutputDevice`] **分开**，且 ⛔ **绝不静默
    /// 改用默认设备**：用户在设置里选了哪台就必须是哪台，打不开就响亮报错
    /// 并**点名** —— 静默换一台会让用户以为声音走了 A 设备、实际走了 B 设备，
    /// 排查方向被彻底带偏（与本枚举其它"分开报错"的裁决同一理由）。
    #[error(
        "the requested output device \"{name}\" is not available; \
         refusing to fall back to the default output device"
    )]
    NamedOutputDeviceUnavailable {
        /// 用户指定的输出设备显示名（原样回显，便于定位）。
        name: String,
    },

    /// ⭐ 用户**按名指定**的输入设备不在场（T-FIX-71）：与输出侧同款裁决，
    /// ⛔ 不静默改用默认输入设备，报错点名。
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
    ///
    /// ⚠ 与 [`DeviceError::NoSupportedConfigs`] 分开：后者的文案含 "output" ⇒ 复用会把
    /// "没有输入配置"报成输出侧的问题。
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
    ///
    /// ⭐ **T-FIX-72 起 [`negotiate`] 不再产生这个错误**：实时通路已有采样率
    /// 转换，协商改为接受设备率并在 [`NegotiatedConfig`] 里如实标记两侧
    /// 采样率（设备行/装载报告会写明正在转换，⛔ 不是静默转换）。本变体
    /// 保留在公共 API 里（下游的错误分流与文案不因政策变更而静默失效），
    /// 其原文仍可用于需要"点名两侧数值 + 补救办法"的场合。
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

    /// 请求了独占模式，但 cpal 0.18 没有该能力（见模块文档）。
    #[error("exclusive (non-shared) mode is not supported by this backend")]
    ExclusiveModeUnsupported,

    /// 后端返回的错误（设备忙、权限不足、配置失效……）。
    #[error("audio backend error: {0}")]
    Backend(#[from] cpal::Error),

    /// ⭐ **建流宿主线程**出了问题（T-FIX-225 返工）。
    ///
    /// 三种情形共用一条：线程创建失败、线程在报告读数前 panic、线程已经退出导致
    /// 控制命令发不出去（此时句柄不该再被当成"能出声"）。
    ///
    /// ⚠ 与 [`DeviceError::Backend`] **分开**：后端错误是"设备那边拒绝了"，这一条是
    /// "我们自己的宿主线程没了"。合并会让"声卡没插"与"线程死了"同一个码，把排查
    /// 方向带偏（与本枚举其它"分开报错"的裁决同一理由）。
    #[error("audio stream owner thread failed: {reason}")]
    OwnerThread {
        /// 可读原因（含 HRESULT / panic 现场）。
        reason: String,
    },
}

/// 启动开设备失败的**稳定分类**（T-FIX-2014002，审计 476 F1/F5）。
///
/// 调用方（app 的启动提示）按它选文案：**忙**与**缺**是两条不同的下一步
/// （关占用程序/改选设备 vs 插上设备/到「设置 → 音频」检查），必须分开说。
/// 分类只认 cpal 的种类码（[`backend_error_kind_code`] 同款口径），
/// ⛔ 不把 `cpal::Error` / `cpal::ErrorKind` 泄漏到 app 公共面（D19 的同一条纪律：
/// app 里一个 `cpal::*` 都不出现；引擎是设备错误码的**唯一**权威，见 D25）。
///
/// 口径（实测自 cpal 0.18.2 vendored 源码）：
/// * `Busy` —— `Backend` 且种类是 `DeviceBusy`：WASAPI `AUDCLNT_E_DEVICE_IN_USE`、
///   ALSA `EBUSY`/`EAGAIN`、PulseAudio `Busy` 都落在这里；cpal 文档原话是
///   "the device is temporarily in use by another application"。
/// * `Missing` —— 没有默认输出设备，或打开时设备已经不在了
///   （`Backend` 且种类是 `DeviceNotAvailable`：本文件既有口径是"设备消失"，
///   见 `is_endpoint_loss_kind`）；用户侧的下一步与"缺失"相同（插上/检查设置）。
/// * `Other` —— 其余一切：点名设备不在场与采样率不符**也**落在这里 —— 它们的文案
///   本来就各走一支（调用方直接按变体匹配，⛔ 不经本分类）；配置不支持、后端其它
///   错误、宿主线程失败同样走通用文案。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceOpenFailureKind {
    /// 没有默认输出设备，或打开时设备已经不在了。
    Missing,
    /// 后端说设备正被其它程序占用。
    Busy,
    /// 其余失败（调用方按变体另行分流，或走通用文案）。
    Other,
}

impl DeviceError {
    /// 启动开设备失败按"忙 / 缺"二分的稳定分类（见 [`DeviceOpenFailureKind`]）。
    #[must_use]
    pub fn open_failure_kind(&self) -> DeviceOpenFailureKind {
        match self {
            DeviceError::NoDefaultOutputDevice => DeviceOpenFailureKind::Missing,
            DeviceError::Backend(error) if error.kind() == cpal::ErrorKind::DeviceBusy => {
                DeviceOpenFailureKind::Busy
            }
            DeviceError::Backend(error) if error.kind() == cpal::ErrorKind::DeviceNotAvailable => {
                DeviceOpenFailureKind::Missing
            }
            _ => DeviceOpenFailureKind::Other,
        }
    }
}

/// 设备的可枚举信息（**非实时路径**：允许分配字符串）。
/// 输出侧由 [`enumerate_output_devices`] 产出、输入侧由
/// [`enumerate_input_devices`] 产出，字段口径一致（`channels` / `sample_rate` /
/// `sample_format` / `supported` 都指**该方向**的配置）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// 设备显示名（`cpal::Device` 的 `Display`）。
    pub name: String,
    /// 设备稳定标识（`DeviceTrait::id`；失败时为空）。
    pub id: String,
    /// 是否为宿主在该方向的默认设备（按 `id` 比对；`id` 读不到时为 `false`，
    /// ⛔ 不靠显示名猜 —— 显示名可以重名）。
    pub is_default: bool,
    /// 默认配置的通道数。
    pub channels: u16,
    /// 默认配置的采样率。
    pub sample_rate: u32,
    /// 默认配置的采样格式。
    pub sample_format: SampleFormat,
    /// 全部受支持配置的可读描述（[`describe`] 的格式：逐范围一行
    /// `Nch MIN-MAXHz FORMAT buffer LO..=HI`）。范围读不到 ⇒
    /// `unavailable: <后端原文>`（响亮写进字段，⛔ 不静默留空 —— 枚举的
    /// 用途就是诊断，缺这一格正是最该被看见的事实）。
    pub supported: String,
    /// 默认配置探针失败时的**降级原因**；`None` = 默认配置正常。
    ///
    /// ⭐ T-FIX-1910 / T-FIX-2002226：不能因为 `default_input_config()` /
    /// `default_output_config()` / WASAPI 混音格式读失败就把设备从清单里删掉
    /// —— 能按名打开的 endpoint 仍要出现在面板上。此时
    /// `channels` / `sample_rate` / `sample_format` 优先取支持范围（仅用于
    /// 显示，打开设备仍走真实协商）；连支持范围都读不到则三格为 0，并把
    /// 原因写进本字段，调试输出/面板状态行必须原样/摘要带出。
    pub degraded: Option<String>,
}

/// 把一台设备的受支持范围收成 [`DeviceInfo::supported`] 的文本。
///
/// 输入/输出两条腿共用；Windows 的输入腿仍是 cpal，故这里不能按平台裁掉。
fn supported_text(ranges: &Result<Vec<SupportedStreamConfigRange>, cpal::Error>) -> String {
    match ranges {
        Ok(ranges) if !ranges.is_empty() => describe(ranges),
        Ok(_) => "none reported".to_owned(),
        Err(error) => format!("unavailable: {error}"),
    }
}

/// 默认配置探针失败时的**显示用** fallback（输入/输出共用同一口径）。
///
/// 从支持范围的第一条取通道数/格式；采样率优先 48 kHz（范围包含时），
/// 否则取范围下限。返回 `None` 表示连支持范围都读不到 —— 调用方仍保留
/// 设备（name/id 条目），但三格记 0 并写降级原因。
///
/// ⚠ 这里只决定**面板/调试读数**；真正打开设备仍走默认配置 / 支持范围协商，
/// ⛔ 不拿这份 fallback 当打开配置。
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
///
/// ⭐ T-FIX-2002226：**不因单台设备的 `default_output_config()` 读取失败而丢弃
/// 该设备**。与输入腿（T-FIX-1910）同口径：优先用支持范围填显示字段，连范围
/// 都读不到也保留 name/id 条目，并把原因写进 [`DeviceInfo::degraded`]，由
/// 面板状态行/调试输出响亮带出。
///
/// # Errors
///
/// 后端拒绝枚举（例如音频守护进程不可用）→ [`DeviceError::Backend`]；
/// 音频后端线程不在 → [`DeviceError::OwnerThread`]。
pub fn enumerate_output_devices() -> Result<Vec<DeviceInfo>, DeviceError> {
    // ⚠ 必须在**后端线程**上枚举：cpal 的 `IMMDeviceEnumerator` 是进程级单例
    // （`Devices::new()` 用的就是它），谁先枚举它就把那间公寓绑死。界面线程
    // 先枚举过，后端线程之后重建流就会跨公寓 ⇒ `RPC_E_CHANGED_MODE`。
    on_audio_thread(enumerate_output_devices_here)
}

/// ⭐ T-FIX-2005424：当前输出设备支持的标准采样率（见 [`supported_sample_rates`]）。
///
/// 与 [`enumerate_output_devices`] 同款线程纪律：查询走**后端线程**
/// （`on_audio_thread`；Windows 上 cpal 的进程级 `IMMDeviceEnumerator`
/// 公寓绑死问题，见 T-FIX-225）。查不到（无后端线程 / 设备不在场 / 范围读
/// 失败）⇒ 返回空 —— 调用方（音频设置面板）据此写明不支持切换，
/// ⛔ 不把失败静默成“只有一个率”。
#[must_use]
pub fn output_device_supported_sample_rates(device_name: Option<&str>) -> Vec<u32> {
    let name = device_name.map(str::to_owned);
    on_audio_thread(move || output_device_supported_sample_rates_here(name.as_deref()))
        .unwrap_or_default()
}

/// [`output_device_supported_sample_rates`] 的本体：只在后端线程上执行。
///
/// Windows 上由自研 WASAPI 腿回答：`probe` 给出的可协商范围只有混音格式那
/// 一个点（`wasapi_output::supported_range`），所以结果恒为单个率 ⇒
/// 面板写明不支持切换（共享模式下换格式要独占模式，本仓不支持独占）。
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
///
/// Windows 上由自研 WASAPI 腿回答（[`wasapi_output::enumerate_outputs`]）：输出设备的
/// 名字 / id / 混音格式必须与**打开那条流**读到的完全同源，否则"设置里选了 A、
/// 实际开到 B"这类错位会在两套枚举之间悄悄发生。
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
/// 只是方向换成输入（默认配置读 `default_input_config`、范围读
/// `supported_input_configs`、默认设备读 `default_input_device`）。
/// 无声卡时返回空 `Vec`（不是错误）。
///
/// ⭐ T-FIX-1910：**不因单个设备的 `default_input_config()` 失败而丢弃该设备**。
/// 优先用 `supported_input_configs()` 的 fallback 配置填充显示字段；连支持范围
/// 都读不到也保留 name/id 条目，并把原因写进 [`DeviceInfo::degraded`]。
/// 整个枚举失败（`host.input_devices()` / 后端拒绝）仍走 [`DeviceError`] 上抛，
/// 由面板状态行响亮显示，⛔ 不再被 `unwrap_or_default()` 吞成空清单。
///
/// # Errors
///
/// 后端拒绝枚举 → [`DeviceError::Backend`]；音频后端线程不在 →
/// [`DeviceError::OwnerThread`]。
pub fn enumerate_input_devices() -> Result<Vec<DeviceInfo>, DeviceError> {
    on_audio_thread(enumerate_input_devices_here)
}

/// 把一台设备的枚举结果收成 [`DeviceInfo`]（⭐ T-FIX-1910 / T-FIX-2002226）。
///
/// 纯函数：设备句柄的读取（name/id/ranges/default）由调用方完成，这里只做
/// **取舍**。`default_config` 失败**不返回 `None`** —— 设备条目仍以 name/id
/// 保留，能读到支持范围就用 [`fallback_display_config`] 填显示值，读不到则
/// 三格记 0 并在 `degraded` 写明原因。调用方据此保证“探针失败 ≠ 从面板消失”。
///
/// `direction` 只用于降级文案（`输入` / `输出`），两条腿的取舍完全一致。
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
            // ⭐ 默认配置探针失败 ≠ 设备不可用。能用支持范围取到范围就
            // 按范围填显示值；连范围都读不到也保留 name/id 条目，并写降级原因。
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
/// 纪律：默认输出配置读失败仍保留设备行，并写 `degraded` 让面板/调试输出可见。
///
/// Windows 输出走自研 WASAPI 腿（[`wasapi_output::enumerate_outputs`]），本包装
/// 只服务非 Windows 的 cpal 枚举；测试仍跨平台覆盖这条纯取舍。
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

/// [`enumerate_input_devices`] 的本体：只在后端线程上执行。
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

/// ⭐ **按名选设备的纯决策**（T-FIX-71）：在已枚举到的显示名清单里找 `want`，
/// 返回**首个**下标；找不到 ⇒ `None`。
///
/// 口径（写死，⛔ 不留模糊空间）：
/// - **精确相等**才算命中 —— ⛔ 不做前缀 / 子串 / 忽略大小写匹配：设备名是
///   用户在设置里选定的那台设备的身份，近似命中等于选错设备；
/// - 显示名**可以重名**（同型号两台 USB 设备），重名时取首个 —— 枚举顺序
///   由后端决定，调用方若在意区分应改用 [`DeviceInfo::id`]（本函数的输入
///   只是名字清单，拿不到 id，这是它的能力边界，如实写明）；
/// - 本函数**纯**（不触设备）⇒ CI 无声卡也可判；cpal 侧的取设备逻辑
///   （[`select_output_device`] / [`select_input_device`]）只准经它决策，
///   ⛔ 不另写一份查找（两处政策漂移正是本文件反复消灭的形态）。
#[must_use]
pub fn pick_named_device_index(names: &[String], want: &str) -> Option<usize> {
    names.iter().position(|name| name == want)
}

/// 按名（或默认）取一台**输出**设备（T-FIX-71 的选择点，输出侧唯一实现）。
///
/// - `want_name == None` ⇒ 系统默认输出设备（**现行为**，缺失 ⇒
///   [`DeviceError::NoDefaultOutputDevice`]）；
/// - `Some(name)` ⇒ 在宿主枚举里按 [`pick_named_device_index`] 精确命中；
///   枚举不到 ⇒ [`DeviceError::NamedOutputDeviceUnavailable`]（点名，
///   ⛔ 不回退默认）；枚举本身被后端拒绝 ⇒ [`DeviceError::Backend`]。
///
/// ⚠ T-FIX-409 之后**只在非 Windows 上用**：Windows 的输出腿由
/// [`wasapi_output::probe`] 选设备（同一份 [`pick_named_device_index`] 政策，
/// 只是枚举器来自自研腿）。留着它是因为输入腿与非 Windows 输出腿仍走 cpal。
#[cfg(not(windows))]
fn select_output_device(host: &Host, want_name: Option<&str>) -> Result<Device, DeviceError> {
    let want = some_or_return!(
        want_name,
        host.default_output_device()
            .ok_or(DeviceError::NoDefaultOutputDevice)
    );
    let devices: Vec<Device> = host.output_devices()?.collect();
    let names: Vec<String> = devices.iter().map(ToString::to_string).collect();
    let picked =
        pick_named_device_index(&names, want).and_then(|index| devices.into_iter().nth(index));
    if let Some(device) = picked {
        return Ok(device);
    }
    Err(DeviceError::NamedOutputDeviceUnavailable {
        name: want.to_owned(),
    })
}

/// 按名（或默认）取一台**输入**设备：与 [`select_output_device`] 同构同口径，
/// 只是方向换成输入（缺失默认 ⇒ [`DeviceError::NoDefaultInputDevice`]；
/// 指定名不在场 ⇒ [`DeviceError::NamedInputDeviceUnavailable`]）。
fn select_input_device(host: &Host, want_name: Option<&str>) -> Result<Device, DeviceError> {
    let want = some_or_return!(
        want_name,
        host.default_input_device()
            .ok_or(DeviceError::NoDefaultInputDevice)
    );
    let devices: Vec<Device> = host.input_devices()?.collect();
    let names: Vec<String> = devices.iter().map(ToString::to_string).collect();
    let picked =
        pick_named_device_index(&names, want).and_then(|index| devices.into_iter().nth(index));
    if let Some(device) = picked {
        return Ok(device);
    }
    Err(DeviceError::NamedInputDeviceUnavailable {
        name: want.to_owned(),
    })
}

/// ⭐ **输入侧的格式协商**（[A④]）：**纯函数**，⛔ 不触碰真实设备 ⇒ CI/本机均可单测。
///
/// 与输出侧的 [`negotiate`] **同一份政策**：本函数**委托**给它，⛔ 不复制一份选择逻辑
/// （否则两侧会漂移，正是"同类情形两处政策不同"的形态）。
///
/// 与输出侧唯一的差别是**错误措辞**：输入侧若需要报告"没有默认设备"，
/// 调用方应当用 [`DeviceError::NoDefaultInputDevice`]（本函数自身**不会**产生它 ——
/// 它只做"从已枚举到的配置里选择"）。
///
/// # Errors
/// 与 [`negotiate`] 相同：`NoSupportedConfigs`／`UnsupportedSampleFormat`／
/// `UnsupportedConfig`／`ExclusiveModeUnsupported`。
pub fn negotiate_input(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
) -> Result<NegotiatedConfig, DeviceError> {
    // ⭐ 唯一的输入侧差异：空范围报**输入专用**错误；其余一律委托给 `negotiate`
    //（⛔ 不复制选择逻辑，免得两侧政策漂移 —— 那正是"同类情形两处政策不同"的形态）。
    if supported.is_empty() {
        return Err(DeviceError::NoSupportedInputConfigs);
    }
    negotiate(supported, want)
}

/// [`negotiate_input`] 的 trace 版：与它**同一条实现**，多收一份逐步记录
/// （口径见 [`negotiate_traced`]）。空范围时 trace 里就是拒绝那一步本身。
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
    negotiate_traced(supported, want)
}

/// 设备能力与请求的协商（**纯函数**，不触碰真实设备 ⇒ CI 上可单测）。
///
/// 选择规则（按优先级）：
///
/// 1. 优先 `f32` + 请求的采样率 + 请求的通道数（立体声不足时接受设备的默认通道数）；
/// 2. 采样率匹配但通道数不同 ⇒ 接受设备通道数；
/// 3. 设备给不了请求率 ⇒ **按设备的首选标准率开流 + 实时采样率转换**
///    （T-FIX-72）：结果里 [`NegotiatedConfig::source_rate`] 记引擎侧的率、
///    [`NegotiatedConfig::sample_rate`] 记设备实际率，两者不同即
///    [`NegotiatedConfig::resampling`] —— 设备腿据此装转换器，设备行/装载
///    报告如实写明"正在转换"，⛔ 不是静默退回（T-FIX-59 的响亮口径保留在
///    **报告**里，而不是拒绝里：44100-only 设备在真实环境里太常见，
///    拒绝等于不出声；照 Logic Pro 口径，率不一致时转换后以正确速度出声）；
/// 4. `f32` 完全不可用 → [`DeviceError::UnsupportedSampleFormat`]（不静默做格式转换，
///    因为那会引入一条未经确定性验证的样本路径 [ARCH-DET-001]）。
///
/// # Errors
///
/// 见上；另有 [`DeviceError::UnsupportedConfig`] / [`DeviceError::NoSupportedConfigs`]。
pub fn negotiate(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
) -> Result<NegotiatedConfig, DeviceError> {
    negotiate_traced(supported, want).0
}

/// [`negotiate`] 的 trace 版（T-FIX-70，调试输出的数据源）：与它**同一条
/// 实现**（`negotiate` 就是本函数丢弃 trace 的薄壳，判据钉死两者结果一致），
/// 多收一份逐步记录 —— 请求与设备能力的第一行、每一步的命中/未命中、
/// 最后一行是最终结果。trace 是**控制面诊断文本**（英文，与 [`DeviceError`]
/// 的 Display 同语言，嵌进上层报告行），⛔ 不进实时路径。
pub fn negotiate_traced(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
) -> (Result<NegotiatedConfig, DeviceError>, Vec<String>) {
    let mut trace = Vec::new();
    let result = negotiate_inner(supported, want, &mut trace);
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
///
/// 从一组已枚举到的 `SupportedStreamConfigRange` 里挑出本工程认识的标准率
/// （`SampleRate::ALL`：44100/48000/88200/96000/192000，升序）：某率当选 ⇔
/// 至少一条 **f32** 范围含它（`negotiate` 第 ①/② 步能用的率；通道数不限 ——
/// 第 ② 步接受设备通道数）。只认标准率：cpal 范围常报 `8000..=192000` 这类
/// 连续区间，直接全列会给用户一堆工程不支持的怪率。
///
/// 用途：「设置 → 音频」采样率选择器的选项来源。返回空 ⇒ 设备不可读/无 f32
/// 范围 ⇒ 面板写明不支持切换（⛔ 不编一个率出来）。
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

/// [`negotiate`] 的实现本体；`trace` 逐行记录每一步（见 [`negotiate_traced`]）。
fn negotiate_inner(
    supported: &[SupportedStreamConfigRange],
    want: &EngineConfig,
    trace: &mut Vec<String>,
) -> Result<NegotiatedConfig, DeviceError> {
    trace.push(format!(
        "negotiate: want {} ch @ {} Hz, block {} frames, share {:?}; offered: {}",
        want.channels,
        want.sample_rate,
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
            "negotiate: exclusive mode requested -> refused (backend has no exclusive API)"
                .to_owned(),
        );
        return Err(DeviceError::ExclusiveModeUnsupported);
    }
    if supported.is_empty() {
        trace.push("negotiate: no supported configs -> NoSupportedConfigs".to_owned());
        return Err(DeviceError::NoSupportedConfigs);
    }

    let offered = describe(supported);
    let f32_ranges: Vec<&SupportedStreamConfigRange> = supported
        .iter()
        .filter(|range| range.sample_format() == SampleFormat::F32)
        .collect();
    if f32_ranges.is_empty() {
        trace.push(format!(
            "negotiate: no f32 range (first reported format {:?}) -> UnsupportedSampleFormat",
            supported[0].sample_format()
        ));
        return Err(DeviceError::UnsupportedSampleFormat {
            format: supported[0].sample_format(),
        });
    }
    trace.push(format!(
        "negotiate: {} of {} ranges are f32",
        f32_ranges.len(),
        supported.len()
    ));

    // 1) 精确匹配请求的采样率 + 通道数
    for range in &f32_ranges {
        if range.channels() == want.channels && range.contains_rate(want.sample_rate) {
            trace.push(format!(
                "negotiate: step 1 (exact rate + channels) matched {} ch {}-{} Hz",
                range.channels(),
                range.min_sample_rate(),
                range.max_sample_rate()
            ));
            return Ok(finish(range, want, want.sample_rate));
        }
    }
    trace.push("negotiate: step 1 (exact rate + channels) -> no match".to_owned());
    // 2) 采样率匹配但通道数不同（接受设备默认通道数）
    for range in &f32_ranges {
        if range.contains_rate(want.sample_rate) {
            trace.push(format!(
                "negotiate: step 2 (rate matches, channels differ) matched {} ch {}-{} Hz",
                range.channels(),
                range.min_sample_rate(),
                range.max_sample_rate()
            ));
            return Ok(finish(range, want, want.sample_rate));
        }
    }
    trace.push("negotiate: step 2 (rate matches, channels differ) -> no match".to_owned());
    // 3) 设备给不了请求率 ⇒ 按设备首选标准率开流，实时通路做采样率转换
    //    （T-FIX-72，取代 T-FIX-59 的响亮拒绝）：先找同通道数的范围，再任意
    //    范围。`finish` 会把请求率记进 `source_rate`、把设备率记进
    //    `sample_rate` ⇒ `resampling()` 为真 ⇒ 设备腿装转换器、设备行报告
    //    转换中。⛔ 不是静默退回：两侧数值都在协商结果里，报告层必须写明。
    for same_channels in [true, false] {
        for range in &f32_ranges {
            if same_channels && range.channels() != want.channels {
                continue;
            }
            if let Some(config) = range.try_with_standard_sample_rate() {
                trace.push(format!(
                    "negotiate: step 3 (device rate differs) matched {} ch at {} Hz -> resampling from wanted {} Hz",
                    range.channels(),
                    config.sample_rate(),
                    want.sample_rate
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
        want_rate: want.sample_rate,
        offered,
    })
}

/// 对**默认输出设备**做一次只协商、不建流的 trace（T-FIX-70，调试输出在
/// 打开失败时的数据源）：宿主、设备名、能力与 [`negotiate_traced`] 的逐步
/// 记录逐行返回；每一步的失败都写成行（⛔ 不返回 `Err` 把诊断吞掉 ——
/// 本函数存在的意义就是把失败现场说全）。⛔ 不建流、不碰 [`EngineRuntime`]。
#[must_use]
pub fn trace_output_negotiation(want: &EngineConfig) -> Vec<String> {
    // 这条 trace 要读默认设备与它的能力（cpal 调用）⇒ 走后端线程，与建流同公寓。
    let want = *want;
    backend::dispatch(move || trace_output_negotiation_here(&want))
        .unwrap_or_else(|| vec!["trace-output: 音频后端线程不在，无法读设备能力".to_owned()])
}

/// [`trace_output_negotiation`] 的本体：只在后端线程上执行。
///
/// Windows 上走自研腿同一个 `probe`（[`wasapi_output::trace_output`]）—— trace 里写
/// 的设备与真正会被打开的设备**必然**是同一台（同一个函数算出来的）。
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
/// [`negotiate_input_traced`]）。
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
    // 请求的块长只有在设备报告的缓冲区间内才写进 Fixed；否则用 Default，
    // 由后端决定（引擎内部渲染量子仍是 DEFAULT_BLOCK_FRAMES）。
    //
    // ⭐ T-FIX-59 复议：旧实现把采样率退回连坐进这里（`!rate_fallback && ...`），
    // 使退回路径**必然** Default —— 块长可否固定与采样率是否退回是两个独立
    // 问题，连坐只会放大设备侧变量。现本函数根本不接收退回标志，块长接受与否
    // 只由设备报告的区间决定；采样率差由 `source_rate` 与 `sample_rate`
    // 两侧数值如实记录（T-FIX-72），转换在设备腿做，不在这里连坐。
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
        sample_format: SampleFormat::F32,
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
///
/// 存在的唯一理由：cpal 0.18.2 把 `IMMDeviceEnumerator` 缓存在**进程级**
/// `OnceLock` 里（`cpal-0.18.2/src/host/wasapi/device.rs:1145`），没有失效/重建
/// 入口 ⇒ 只要一条活着的 `IAudioClient` 跨过 `audiosrv` 重启，这个进程的
/// `Activate` 就永远失败（`RPC_E_CHANGED_MODE`），只有新进程能恢复（251 的四组
/// 对照实验）。本模块把枚举器**当一次性对象**用：每次枚举 / 打开 / 重建都新起一个，
/// 用完即弃，"重建"于是等价于"新进程"。
///
/// 覆盖范围：Windows 上的**输出**腿（枚举、打开、渲染、重建、端点健康读数）。
/// 输入腿与测试音的格式协商仍走 cpal —— 见模块文档的分工表。
#[cfg(windows)]
mod wasapi_output;

/// 建流线程的 **COM 公寓**（Windows）。
///
/// 为什么必须在这里显式定：`cpal` 的 `host/com.rs` 在**每条线程第一次用到 cpal 时**
/// 调 `CoInitializeEx(COINIT_APARTMENTTHREADED)`（STA），并且**故意容忍**
/// `RPC_E_CHANGED_MODE` —— 注释写明这是为了 ASIO SDK 与 winit 的拖放。对一个
/// "只用来建 WASAPI 流"的专用线程，我们要的恰恰是另一间公寓：WASAPI 取
/// `IAudioClient` 的 `IMMDevice::Activate` 在 **MTA** 线程上才是稳定姿势，而在已经
/// 被定成 STA 的线程上会以 `RPC_E_CHANGED_MODE`（`0x80010106`，"无法在设置线程
/// 模式后对其加以更改"）失败 —— 这正是 T-FIX-225 在界面线程上重建输出流的现场。
///
/// 顺序很重要：**先**定 MTA，再让 cpal 碰这条线程 —— cpal 的 STA 请求会拿到
/// `RPC_E_CHANGED_MODE` 并被它自己忽略（它把这一条当成"已经有公寓了"），线程保持
/// MTA；反过来（先让 cpal 初始化）线程就固定成 STA，再改不回来。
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
        ///
        /// # Errors
        ///
        /// 线程已被别人初始化为 STA（`RPC_E_CHANGED_MODE`）或其他 HRESULT 失败 ⇒
        /// 返回可读原因，调用方报 [`super::DeviceError::OwnerThread`]。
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
        /// （本机实测：新线程上 `CoInitializeEx(STA)` 之后 `CoGetApartmentType` 给 3）。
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
        ///
        /// 红对照（**实测咬合**，T-FIX-251 复验后改对）：把 `bind()` 里的
        /// `COINIT_MULTITHREADED` 换成 `COINIT_APARTMENTTHREADED`（或删掉那次
        /// `CoInitializeEx`）⇒ 这条测试线程的公寓不再是 MTA ⇒ 本判据变红；恢复后绿。
        ///
        /// ⛔ 不要拿"去掉 `backend::run` 里的 `Apartment::bind()`"当红对照：判据体跑在
        /// **测试线程**上，那条改动只影响 `yeban-audio-backend` 线程，本判据照旧绿。
        /// 251 首交回执 §2.4 正是这么写错的，本条注释按实测改正。
        ///
        /// ⚠ 判据体直接跑在测试线程上（每条 `#[test]` 本来就有独立 OS 线程）：
        /// 套一层 `thread::spawn` 会把 panic 消息吞成 `Any { .. }`，红的时候看不出原因。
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
        ///
        /// 这一条挡的是"有人在这条线程上先用过剪贴板/拖放"：那种情况下 MTA 改不回来，
        /// 唯一正确的行为是把原因交给调用方（`DeviceError::OwnerThread`），而不是
        /// 假装成功、等到 `Activate` 再炸。
        ///
        /// 红对照（**实测咬合**）：让 `bind()` 的 `RPC_E_CHANGED_MODE` 分支返回
        /// `Ok(Self { initialized: true })`（即吞掉这个错误）⇒ 本判据的
        /// `Ok(_) => panic!` 命中 ⇒ 变红；恢复后绿。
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
        ///
        /// # Errors
        ///
        /// 不会失败（签名与 Windows 版一致，调用方无需 `cfg`）。
        pub(super) fn bind() -> Result<Self, String> {
            Ok(Self)
        }
    }
}

/// ⭐ **进程唯一的音频后端线程**：所有 cpal 调用都落在这条线程上。
///
/// ## 为什么不"每次建流起一条线程"
///
/// [`apartment`] 只保证"这条线程的公寓是我们定的"。单靠它还不够：
/// cpal 0.18.2 的 WASAPI 后端把 `IMMDeviceEnumerator` 放进**进程级** `OnceLock`
/// （`cpal-0.18.2/src/host/wasapi/device.rs:1145`，`Devices::new()` 也用同一份），
/// 谁先碰音频，这份枚举器就永久属于**那间公寓**。
///
/// 于是"每次重建流起一条新线程"在实测里是这样：第一次打开成功（枚举器在第一条
/// 建流线程的公寓里建起来），`audiosrv` 重启后重建 ⇒ 新线程是**另一间**公寓，
/// `IMMDevice::Activate` 跨公寓调用旧对象 ⇒ `RPC_E_CHANGED_MODE`（`0x80010106`）。
/// `app-225d.log` 的 6~10 次重试就是这个形状（前 5 次是服务还没起来的
/// `no_default_output_device_available`）。
///
/// 所以本模块把**建流、启流、停流、枚举、默认设备查询、流析构**全部收进这一条
/// 线程：公寓只有一间，跨公寓不可能发生，"建流在 A 公寓、重建在 B 公寓"这一类
/// 失败被彻底消除。
///
/// ## 已知边界：`audiosrv` 重启后**仍然开不出流**（本票实测，⛔ 不要当成已修）
///
/// 一台机器上实测（`#[ignore] fn repro_after_service_restart`，见 `tests` 模块）：
///
/// 1. 开一条流并**让它活着**，此时 `sc stop/start audiosrv`；
/// 2. 同一条后端线程重开 ⇒ `RPC_E_CHANGED_MODE`（`0x80010106`）；
/// 3. 把旧流**丢掉**再重开 ⇒ 仍然 `RPC_E_CHANGED_MODE`；
/// 4. 另起一条**新的 MTA 线程**直接问 cpal ⇒ 仍然 `RPC_E_CHANGED_MODE`；
/// 5. 但**新进程**里同样的调用 ⇒ 成功。
///
/// 结论：只要一条**活着的** `IAudioClient` 跨过了 `audiosrv` 重启，这个进程的
/// WASAPI 状态就被打坏了（枚举仍可读，`Activate` 永远失败）。这不是公寓/线程
/// 问题（2/3/4 分别在旧线程、清空后、新公寓上失败，5 排除了机器与服务），而是
/// cpal 0.18.2 把 `IMMDeviceEnumerator` 缓存在**进程级** `OnceLock` 里、且没有任何
/// 失效/重建入口所致 —— 我们改不了那份缓存。
///
/// ⇒ 本模块**不声称**"端点重启后自动恢复出声"。要做到那一步，只有两条路：
/// ① 换掉 cpal 的 WASAPI 路径（自己建 `IMMDeviceEnumerator`/`IAudioClient`，可随时
/// 重建枚举器）；② 给 cpal 打补丁让枚举器可失效重建。两条都超出本票范围，见回执。
///
/// ## 生命周期
///
/// 活到进程结束，不 join、不回收：`cpal::Stream` 只能在这条线程上析构，
/// 而进程退出时 OS 会回收一切；再造一套"优雅关闭"协议只会多出一片死锁面。
/// 线程起不来 / 公寓绑不上 ⇒ 立刻返回，通道随之断开 ⇒ 每个
/// [`dispatch`] 都拿到 `None`，调用方报 [`DeviceError::OwnerThread`]，⛔ 不会
/// 退化成"看起来打开了、其实没声"。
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
    ///
    /// `None` = 后端线程不在（起不来 / 公寓绑不上 / 已经退出）。
    /// 已经在后端线程上 ⇒ 就地执行（重入安全，不会自己等自己）。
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
    /// 于是 [`dispatch`] 一律 `None`。
    fn spawn() -> Sender<Job> {
        let sessions: Sessions = Arc::new(Mutex::new(Vec::new()));
        let _ = SESSIONS.set(Arc::clone(&sessions));
        let (tx, rx) = mpsc::channel::<Job>();
        // `spawn` 失败时闭包（连同 `rx`）被丢弃 ⇒ 通道断开 ⇒ 发送失败。
        let _ = std::thread::Builder::new()
            .name("yeban-audio-backend".to_owned())
            .spawn(move || run(rx, &sessions));
        tx
    }

    /// 后端线程主循环：先把公寓定成 MTA，再"服务流命令 → 取一件新活"轮转。
    fn run(jobs: Receiver<Job>, sessions: &Sessions) {
        // 公寓绑不上就退出：通道断开，之后每个 `dispatch` 都报 OwnerThread。
        //
        // ⚠ 守卫必须**一直持有到线程结束**（T-FIX-409 修）：`Apartment` 的 `Drop` 会
        // `CoUninitialize`，所以写成 `if Apartment::bind().is_err() { return }` 会在
        // 绑成功的那一刻就把这间公寓拆掉 —— 之后本线程的每个 COM 调用都报
        // `CO_E_NOTINITIALIZED(0x800401F0)`。cpal 自己会 `CoInitializeEx`，所以这条
        // 错误在 251 的 cpal 腿上一直被掩盖着；自研 WASAPI 腿（[`wasapi_output`]）
        // 不自己初始化、直接吃这条线程的公寓，于是第一次就把它撞出来了。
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
                // `cpal::Stream` 在这里（后端线程上）析构 —— 这正是它该在的地方。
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
///
/// 所有会碰到 cpal 的公开入口都经这里 —— 包括**枚举**：cpal 的 WASAPI 枚举器是
/// 进程级单例，谁先枚举谁就把它钉在自己的公寓上，之后的建流/重建流就必须住在
/// 同一间公寓里（[`backend`] 的模块文档有完整因果链）。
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
/// 不再持有 `OutputStreamHandle`（流句柄必须留在控制面 / 后端会话里）。
///
/// `poll_endpoint` 仍然把真正的设备枚举投递到 `yeban-audio-backend` 线程
/// （cpal 要求同公寓），因此本探针可以从任意非实时线程调用。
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
        // `lost > 0` 但种类编号还是 0 不可能发生（同一函数里先存编号后自增），
        // 为了不给"读到半拍"留歧义，这里把编号也当判据。
        let lost_kind = (lost > 0 && lost_kind != 0).then_some(lost_kind);

        if lost_kind.is_some() {
            // 已经失效 ⇒ 不必再枚举设备（省一次分配，也让判决不依赖 host 状态）。
            return classify_endpoint(
                self.device_id.as_deref(),
                self.opened_default,
                None,
                true,
                lost_kind,
            );
        }

        // ⚠ 下面这段要读默认端点 / 枚举设备清单 —— `Devices::new()` 用的正是 cpal 的
        // 进程级枚举器，所以必须走后端线程（同公寓），否则后台线程的每次枚举都会
        // 把枚举器钉在错误的 COM 公寓上，重建流时跨公寓炸 `RPC_E_CHANGED_MODE`。
        let device_id = self.device_id.clone();
        let opened_default = self.opened_default;
        backend::dispatch(move || poll_endpoint_here(device_id.as_deref(), opened_default))
            // 后端线程不在 ⇒ 读不出来，按 Unknown 处理（⛔ 不当成 Ok）。
            .unwrap_or(EndpointHealth::Unknown)
    }
}

/// 已打开的输出流句柄。
///
/// ⭐ **T-FIX-225 返工（`RPC_E_CHANGED_MODE`）之后，本句柄不再持有 `cpal::Stream`。**
/// 流长在**进程唯一的音频后端线程**上（[`backend`]），句柄只发命令。理由见
/// [`backend`] 的模块文档；一句话：cpal 的 WASAPI 枚举器是进程级单例，
/// 只有"所有 cpal 调用都在同一间公寓里"才能保证重建流时 `Activate` 不跨公寓。
///
/// 副作用（有意为之）：`OutputStreamHandle` 从 `!Send` 变成 `Send` —— 它现在只是
/// 一个命令通道 + 一串只读读数，跨线程搬运它就是搬一串数，不再搬 COM 对象。
pub struct OutputStreamHandle {
    /// 流的命令通道（启流 / 停流 / 收尾）。
    ///
    /// ⚠ 断链 = 后端线程已经没了（起不来 / 公寓绑不上 / 已退出）⇒ 调用方拿到
    /// [`DeviceError::OwnerThread`]，而不是一个"看起来还在、其实没声"的句柄。
    hosted: HostedStream,
    /// 打开时协商到的那台设备的显示名（`cpal::Device` 的 `Display`；**控制面**读，
    /// 不在实时路径上）。
    device_name: String,
    negotiated: NegotiatedConfig,
    /// 本次打开的协商 trace（[`negotiate_traced`] 的逐步记录；控制面诊断用，
    /// T-FIX-70）。打开只发生一次、行数个位数 ⇒ 常开收集，调用方按调试
    /// 开关决定打不打印，关闭时输出零差异。
    negotiation_trace: Vec<String>,
    backend_errors: Arc<BackendErrorLog>,
    /// 打开时那台设备的稳定标识（`cpal::DeviceId` 的 `Display`：`"wasapi:{...}"`）。
    ///
    /// `None` = 后端不报 id（`DeviceTrait::id` 报错）。端点健康判决要靠它区分
    /// "同一台设备改名"与"换了一台设备"—— 显示名会重名，id 不会。T-FIX-225。
    device_id: Option<String>,
    /// 打开时选的是不是**系统默认**设备（`device_name == None` 那条路径）。
    ///
    /// 只有它才能判定 [`EndpointHealth::DefaultChanged`]：用户点名选了一台设备时，
    /// 系统默认换到别处**不该**把这条流拽走（那正是 T-FIX-71 的承诺）。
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
    /// [红线 7]）。
    ///
    /// 口径与旧版**逐位相同**：分档只增加读数，不改变这个数。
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
    ///
    /// `Pending` = 回调还没跑第一帧；`Applied` / `Failed` 都是终态。
    /// `Failed` 必须由控制面响亮记录（`RtPriorityReport::machine_line` +
    /// `failure` 的 `Display`），⛔ 不静默降级成"看起来在播"。
    #[must_use]
    pub fn rt_priority(&self) -> RtPriorityReport {
        self.rt_priority.report()
    }

    /// 启动流（cpal 建的流默认是停止的，必须显式 `play`）。
    ///
    /// 成功后错误回调重新计入**运行期**（`pause` 之后的 `play` 不把新错误算成关闭期）。
    ///
    /// ⚠ T-FIX-225 返工之后，真正的 `cpal::Stream::play()` 发生在**建流线程**上
    /// （[`stream_owner_thread`]）：本函数只是发一条命令并等回执。这样 cpal 的每一个
    /// 调用（建流、启流、停流、析构）都在**同一个** COM 公寓里发生。
    ///
    /// # Errors
    ///
    /// 设备消失 / 流失效 → [`DeviceError::Backend`]；建流线程已经退出 →
    /// [`DeviceError::OwnerThread`]。
    pub fn play(&self) -> Result<(), DeviceError> {
        self.hosted.play()
    }

    /// 这条流的端点现在还好不好（T-FIX-225；**控制面**按 1 Hz 调，别放进实时路径）。
    ///
    /// 三个事实源，按可信度排序：
    ///
    /// 1. **流自己报的失效**（[`is_endpoint_loss_kind`]）—— 后端已经明说了，最可信；
    /// 2. **系统默认端点换了**（只在打开时选的是默认设备时成立）—— 这条流还活着，
    ///    但它已经不在用户耳朵所在的端点上了（典型：插上耳机，声音还从扬声器出来）；
    /// 3. **点名设备不见了**（打开时按名选的那条路）—— 流多半已经失效，但 cpal 在
    ///    某些后端上不报错，于是界面看起来"在播、没声"。
    ///
    /// ⚠ 本函数会枚举输出设备（`output_devices()` 有分配），所以**只在控制面**调，
    /// 不要在回调或高频 tick 里调。需要把它移出 UI 心跳线程时，先取
    /// [`Self::endpoint_probe`]：探针只持有判决所需的 `Arc`，可在后台线程反复调用。
    #[must_use]
    pub fn poll_endpoint(&self) -> EndpointHealth {
        self.endpoint_probe().poll_endpoint()
    }

    /// 一条端点判决探针：只复制 `device_id` / `opened_default` / 错误日志 `Arc`，
    /// 不克隆流句柄。`Send + 'static`，供后台看护线程按 1 Hz 轮询；
    /// [`Self::poll_endpoint`] 与它共用同一份判决实现，⛔ 不维护第二套分类。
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
    ///
    /// ⚠ 与 [`Self::play`] 同款：真正调 cpal 的是建流线程，本函数发命令等回执。
    ///
    /// # Errors
    ///
    /// 后端不支持暂停 → [`DeviceError::Backend`]；建流线程已经退出 →
    /// [`DeviceError::OwnerThread`]。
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

/// **cpal 数据回调的完整负载** —— 本函数就是"回调体"本身。
///
/// 它存在的唯一理由，是让这条路径**在不打开设备的前提下可被判据执行**：
/// [`open_output`] 建流的闭包、[`NullBackend::render`] 与
/// `crates/yeban-engine/tests/rt_zero_alloc.rs` 的判据 ⑳ 调用**同一个**函数。
/// 因此"往回调里多加了一点事"不再是只能靠读源码发现的事 —— 计数型分配器与
/// 锁/I-O 探针会当场变红。
///
/// 硬要求 #2（模块文档）的字面含义就是本函数体只有一行：**只有** `process_quantum`。
/// ⛔ 在这里加任何东西（`Vec::with_capacity`、`Mutex::lock`、`println!`、`drop`）
/// 都会让判据 ⑳ 的四元组（分配 / 释放 / 锁 / 阻塞 I/O）变红。
///
/// 它是实时路径：零分配、零锁、零阻塞 I/O、零日志 [红线 7 / `MUST-GATE-001`]。
pub fn render_callback(runtime: &mut EngineRuntime, data: &mut [f32], channels: u16) {
    runtime.process_quantum(data, channels);
}

/// **相邻回调播放时间戳的跳跃帧数**（纯函数，便于无声卡单测）。
///
/// 入参：上一次 `OutputCallbackInfo::timestamp().playback`（首回调为 `None`）、
/// 本次播放时间戳、本次缓冲**期望帧数**、设备采样率（Hz）。
///
/// 口径：`elapsed_frames = playback 间隔 × sample_rate`；返回值是
/// `elapsed_frames − expected_frames` 的**饱和差**（`0` = 没有跳跃）。
///
/// - 首回调（`previous = None`）⇒ `0`（没有参照，不报假 xrun）；
/// - 时间戳回退/非单调（`checked_duration_since` 为 `None`）⇒ `0`（不把时钟回拨
///   当成掉帧）；
/// - `expected_frames == 0` 或 `sample_rate == 0` ⇒ `0`（读数无效，不编数字）。
///
/// ⚠ 设备后端可能在缓冲边界上有 ±1 帧的取整抖动；本函数按**整数帧**向下取整，
/// 只有真正超过一个完整缓冲的间隔才算跳跃。返回值单位是**帧**（不是毫秒）。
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
/// 为什么要有这一层：cpal 腿拿到的是 `StreamInstant`，自研 WASAPI 腿只有墙上时钟
/// 测出的 [`Duration`] —— 但"多少帧算掉帧"的口径**只能有一份**，否则两条腿的
/// xrun 读数会各说各话。于是口径落在这里，[`callback_gap_frames`] 只是它的
/// "先做差"前缀。
///
/// 口径与 [`callback_gap_frames`] 逐位相同：
/// - `elapsed = None`（没有参照 / 时钟回退）⇒ `0`；
/// - `expected_frames == 0` 或 `sample_rate == 0` ⇒ `0`；
/// - 否则 `elapsed × sample_rate` 取整帧后减去 `expected_frames`（饱和到 0）。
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
    elapsed_frames.saturating_sub(expected_frames)
}

/// **回调时间戳观测器**（每个输出流一个；住在 cpal 数据回调的闭包里）。
///
/// 只保存上一次播放时间戳与设备采样率；[`Self::observe`] 只用整数算术，
/// **零分配、零锁、零 I/O**（红线 7）。
pub struct CallbackGapObserver {
    sample_rate: u32,
    previous_playback: Option<cpal::StreamInstant>,
}

impl CallbackGapObserver {
    /// 新建观测器（首个回调没有参照）。
    #[must_use]
    pub const fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            previous_playback: None,
        }
    }

    /// 观察一次回调并把本次播放时间戳记为下一次的参照；返回跳跃帧数。
    pub fn observe(&mut self, playback: cpal::StreamInstant, expected_frames: usize) -> u64 {
        let gap = callback_gap_frames(
            self.previous_playback,
            playback,
            expected_frames,
            self.sample_rate,
        );
        self.previous_playback = Some(playback);
        gap
    }
}

/// **带时间戳观测的等率输出回调体** —— [`open_output`] 的直通腿调用它。
///
/// 顺序固定：先算跳跃（纯算术）⇒ [`EngineRuntime::record_callback_gap`] 记账
/// ⇒ 仍然只调用 [`render_callback`] 渲染。⛔ 不改变渲染输出、⛔ 不分配/加锁/打印。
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
/// `cpal::OutputCallbackInfo` 可递（时间戳由它自己的 [`wasapi_output::GapClock`] 从
/// 墙上时钟取），但"先记账、再渲染"这一步必须与 cpal 腿**同一份**代码。
///
/// 于是这条腿不是"另一个回调"，而是同一个回调的**后半段**：
/// [`render_callback_observed`] = 取时间戳 ⇒ 本函数；自研腿 = 取间隔 ⇒ 本函数。
/// ⛔ 别把 `record_callback_gap` 抄第二份到自研腿里 —— 那样两边的 xrun 口径就会漂。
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
/// [`open_output`] 的闭包持有的就是它（而不是裸的 [`EngineRuntime`]）。
///
/// 结构：运行时仍按**工程率**渲染（走带、事件、快照的时基一位不动），
/// 每次渲染一个 128 帧量子进预分配的 `scratch`，再由
/// [`crate::resample::RateConverter`] 换成**设备率**填进 cpal 的缓冲。
/// 转换器与暂存都在构造期分配 ⇒ 回调稳态零分配（判据 ㊻ 与 ⑳ 同口径钉住）。
pub struct ConvertedOutput {
    /// T-FIX-2004545：运行时**恒装箱**。`EngineRuntime` 约 180 KiB，按值内联进
    /// 本结构会让"异率转换腿"在构造闭包时把整份运行时搬上调用栈（栈溢出隐患）。
    runtime: Box<EngineRuntime>,
    converter: crate::resample::RateConverter,
    /// 一个工程率量子的交错暂存（`DEFAULT_BLOCK_FRAMES × channels`，构造期分配）。
    scratch: Box<[f32]>,
}

impl ConvertedOutput {
    /// 按协商结果组装。`negotiated.resampling()` 为假（等率）⇒ 返回 `None`
    /// （调用方必须走 [`render_callback`] 的逐位直通路径，⛔ 不许"顺手"过一遍
    /// 转换器 —— 等率直通是回归判据钉住的现行为）。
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
    /// 但必须与产品路径共用同一个组装点，⛔ 不许判据专用近路）。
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
    /// 转换器来决定走哪条腿，再把运行时装进来 —— 避免"先按值交出运行时、
    /// 失败再退回"的借用死结，也不需要任何 panic 路径）。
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
/// 抽成具名函数：[`open_output`] 在异率时建流的闭包与
/// `crates/yeban-engine/tests/rt_zero_alloc.rs` 的判据 ㊻ 调用**同一个**
/// 函数 ⇒ 往这条路径里加分配/锁/I-O 会当场变红。
///
/// 推进形态：`data` 是**设备率**的交错缓冲；循环「渲染一个工程率量子到
/// 暂存 ⇒ 逐帧喂转换器 ⇒ 转换器把设备率帧排进 `data`」直到 `data` 的整帧
/// 部分填满（尾部不足一帧的样本保持原值，与 [`crate::rt::EngineRuntime::process_quantum`]
/// 的既有契约一致）。转换器自带待排输出：上一个回调没排完的帧在本回调
/// 先排（`push_frame` 的排空尝试），顺序不乱、样本不丢。
///
/// 实时约束（红线 7）：零分配、零锁、零阻塞 I/O、零日志 —— 渲染走
/// [`render_callback`]（判据 ⑳ 已钉），转换只做定长乘加（判据 ㊻ 钉）。
pub fn render_callback_converted(state: &mut ConvertedOutput, data: &mut [f32], channels: u16) {
    let ConvertedOutput {
        runtime,
        converter,
        scratch,
    } = state;
    let channels = usize::from(channels.max(1));
    let total_frames = data.len() / channels;
    let mut filled = 0usize;
    while filled < total_frames {
        render_callback(runtime, scratch, channels as u16);
        let frames = scratch.len() / channels;
        for index in 0..frames {
            let frame = &scratch[index * channels..(index + 1) * channels];
            // ⚠ `frame` 借 `scratch`、`converter` 是另一字段：两者是不相交
            // 字段借用（已由上面的解构拆开），编译期成立。
            //
            // `data` 填满后余下的帧**仍要喂完**：已渲染出来的样本丢掉任何
            // 一个都会让流错位；它们的输出留在转换器里待排，下一个回调
            // 先排（`push_frame` 对满的 `out` 只收不排）。追加量 ≤ 一个
            // 量子，落在转换器的历史深度不变式内（见 `resample` 模块文档）。
            converter.push_frame(frame, data, &mut filled);
        }
    }
}

/// **带时间戳观测的异率输出回调体** —— [`open_output`] 的转换腿调用它。
///
/// 与 [`render_callback_observed`] 同一条顺序：先算跳跃并记账，再走
/// [`render_callback_converted`]（渲染仍只经 [`render_callback`]）。帧数按**设备率**
/// 的交错缓冲计算（`data.len() / channels`），与 cpal 的播放时间戳同一时基。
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
/// [`render_callback_with_gap`] 同款：两条腿共用"先记账、再渲染"这一段，
/// 只有"跳跃帧数从哪来"不同。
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
///
/// `xrun_count == 0` ⇒ 明确写"连续"；非零时写出次数与最大跳跃帧数，并在
/// `sample_rate > 0` 时附带毫秒换算。⛔ 不把"后端错误计数"混进来（那是另一个读数）。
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
/// （见 [`open_output`]）。
///
/// 真实设备相关的一切（枚举能力、协商、建流）都在这里，并且**只返回 `Result`**。
/// 无声卡环境下返回 [`DeviceError::NoDefaultOutputDevice`]，绝不 panic。
///
/// # Errors
///
/// 同 [`open_output`]。
pub fn open_output_boxed(
    want: &EngineConfig,
    runtime: Box<EngineRuntime>,
) -> Result<OutputStreamHandle, DeviceError> {
    open_output_boxed_impl(want, runtime, None)
}

/// ⭐ **按名打开输出设备**（T-FIX-71）：`device_name` 是用户在音频设置里
/// 选定的设备显示名（来自 [`enumerate_output_devices`] 的 [`DeviceInfo::name`]）。
///
/// 与 [`open_output_boxed`] 的唯一差别是**选设备那一步**：经
/// [`select_output_device`] 精确命中；指定的设备不在场 ⇒
/// [`DeviceError::NamedOutputDeviceUnavailable`]（点名，⛔ 不静默回退默认
/// 设备）。协商、建流、回调腿与默认路径**同一份实现**（本函数只把名字
/// 传进同一条 impl），⛔ 不复制第二份打开逻辑。
///
/// # Errors
///
/// 同 [`open_output`]，另加 [`DeviceError::NamedOutputDeviceUnavailable`]。
pub fn open_output_boxed_named(
    want: &EngineConfig,
    runtime: Box<EngineRuntime>,
    device_name: Option<&str>,
) -> Result<OutputStreamHandle, DeviceError> {
    open_output_boxed_impl(want, runtime, device_name)
}

/// [`open_output_boxed`] 与 [`open_output_boxed_named`] 的**唯一实现**：
/// `device_name == None` = 默认设备（现行为）；`Some(名)` = 按名精确选。
///
/// ⭐ **T-FIX-225 返工**：真正的 cpal 调用（枚举、协商、`Activate`、建流）不在调用方
/// 线程上发生，而是在 [`stream_owner_thread`] 里 —— 那条线程的 COM 公寓由我们显式
/// 定成 MTA（[`apartment::Apartment::bind`]）。原因见模块头「为什么流必须长在自建线程上」。
///
/// 失败路径**逐条**与旧版一致：建流失败 → 同一个 [`DeviceError`] 原样返回（不包装、
/// 不改文案，调用方的分流与文案不受影响）。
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
    // ⭐ 整段 cpal 工作（枚举 / 协商 / `Activate` / 建流）都在后端线程上发生，
    // 建好的流也留在那里（`register_session`）。调用方只拿到读数 + 一条命令通道。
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
///
/// 两条腿的差别只在"由谁建"：
///
/// | 变体 | 谁建 | 用在哪 |
/// | --- | --- | --- |
/// | [`Self::Cpal`] | cpal | 输入腿（全平台）、**非 Windows** 的输出腿 |
/// | [`Self::Wasapi`] | [`wasapi_output`] | Windows 输出腿（T-FIX-409） |
///
/// ⚠ 两个变体的内部对象都**不是** `Send`/跨线程可用的普通数据：`cpal::Stream` 只能在
/// 建它的线程上启停析构，自研腿的 `StreamHandle` 则自带渲染线程（命令通道是 `Send`）。
/// 它们一律留在 [`backend`] 的线程上（或自研腿自己的渲染线程上），⛔ 不进调用方的句柄。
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
///
/// 输出流、输入流、测试音三条路径共用：`cpal::Stream` 是 `!Send`，只能在建它的
/// 线程上启停与析构；把流换成命令通道之后，句柄本身变成 `Send`，而
/// "建流 / 启流 / 停流 / 析构都在同一间公寓"这条不变量由 [`backend`] 保证。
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
    ///
    /// 两条断链都要报成错误、⛔ 不能当成成功：
    /// ① 发送端发现线程已经没了（起不来 / 已退出）；
    /// ② 命令进了队列但回执没回来（线程在回执前崩了）。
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
/// （下一个 2 ms tick 就轮到它），调用方不必为此阻塞。这与"句柄 Drop 停流"
/// （T-FIX-71 起的约定）一致，而 `Drop` 里 join 一条负责全部音频的长寿线程
/// 本来就是不可能的。
impl Drop for HostedStream {
    fn drop(&mut self) {
        let _ = self.commands.send(StreamCommand::Shutdown);
    }
}

/// 回调线程的实时优先级规格：Linux `SCHED_FIFO` 80；macOS 用请求块长换算
/// `THREAD_TIME_CONSTRAINT_POLICY`（period = 缓冲时长，computation = period/2，
/// constraint = period，不可抢占）。数值全部显式，macOS 腿不发明"缺省"。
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
/// T-FIX-409）。
///
/// 与下面的 cpal 腿只差一件事：**枚举器不缓存**。`probe` 与 `open` 各自新建一个
/// `IMMDeviceEnumerator`，流自己的渲染线程在重建时再新建一个 ⇒ `audiosrv` 重启之后
/// 不用换进程就能恢复出声（251 的四组对照实验证明 cpal 腿做不到：进程级 `OnceLock`
/// 里的那份枚举器没有失效入口）。
///
/// 协商口径一字未改：仍然只把"设备当前的混音格式"当成唯一一条可协商范围（共享模式
/// 的诚实答案），引擎恒按 f32 渲染，设备侧的 16/24/32 位换算只在
/// [`wasapi_output`] 的 `write_frames` 一处发生。
#[cfg(windows)]
fn open_stream_on_this_thread(
    want: &EngineConfig,
    runtime: Box<EngineRuntime>,
    device_name: Option<&str>,
) -> Result<OpenedStream, DeviceError> {
    let target = wasapi_output::probe(device_name)?;
    // T-FIX-225 的口径：打开这一刻就记下"哪台设备、是不是默认"，之后判端点只能靠它。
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

    // 两条腿与 cpal 版同构：等率直通 / 异率转换。差别只在"跳跃帧数从哪来"——
    // 自研腿没有 `cpal::OutputCallbackInfo`，由渲染线程的墙上时钟给（同一口径的
    // 纯函数算，见 [`callback_gap_frames_for`]）。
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
///
/// ⚠ 只由 [`backend`] 的线程调用：那条线程的 COM 公寓被显式定成 MTA
/// （[`apartment::Apartment::bind`]），而且 cpal 的进程级 `IMMDeviceEnumerator`
/// 也属于这间公寓 —— 这是本函数能成功的前提。在界面线程上直接调用会重新
/// 踩回 `RPC_E_CHANGED_MODE`（`0x80010106`，本单的起因）。
#[cfg(not(windows))]
fn open_stream_on_this_thread(
    want: &EngineConfig,
    mut runtime: Box<EngineRuntime>,
    device_name: Option<&str>,
) -> Result<OpenedStream, DeviceError> {
    let host = cpal::default_host();
    let device: Device = select_output_device(&host, device_name)?;
    // T-FIX-225：打开这一刻就把"是哪台设备、是不是默认设备"记下来 —— 之后判
    // "端点还对不对"只能靠这两个数与当前读数比，`device` 本身在流建好后没法再问。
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

    // 数据回调分两条腿（都是**具名函数**，都受判据钉住）：
    // - 等率 ⇒ `render_callback`（= 只有 `process_quantum`，判据 ⑳）—— 逐位直通；
    // - 异率 ⇒ `render_callback_converted`（渲染仍走 `render_callback`，
    //   外加预分配的流式采样率转换，判据 ㊻）—— T-FIX-72。
    // 先在运行时之外把转换器建好（`None` = 等率/不可转换 ⇒ 直通腿），
    // 再决定运行时装进哪条腿 —— ⛔ 不先按值交出再退回。
    // 错误回调: 只做原子计数与固定缓冲拷贝（零分配 / 零锁 / 零 I/O；打印禁止 [红线 7]）。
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
///
/// 实际实现见 [`open_output_boxed`]；调用方已持有 `Box<EngineRuntime>` 时优先用后者。
///
/// # Errors
///
/// - [`DeviceError::ExclusiveModeUnsupported`]：要求了独占模式；
/// - [`DeviceError::NoDefaultOutputDevice`]：没有默认输出设备（CI 常态）；
/// - [`DeviceError::NoSupportedConfigs`] / [`DeviceError::UnsupportedConfig`] /
///   [`DeviceError::UnsupportedSampleFormat`]：能力不匹配；
/// - [`DeviceError::Backend`]：后端错误（设备忙、权限、配置失效……）。
pub fn open_output(
    want: &EngineConfig,
    runtime: EngineRuntime,
) -> Result<OutputStreamHandle, DeviceError> {
    open_output_boxed(want, Box::new(runtime))
}

/// ⭐ **按名打开输出设备**（T-FIX-71）：[`open_output_boxed_named`] 的
/// 未装箱版（调用方持有按值 `EngineRuntime` 时用）。语义与错误同它。
///
/// # Errors
///
/// 同 [`open_output_boxed_named`]。
pub fn open_output_named(
    want: &EngineConfig,
    runtime: EngineRuntime,
    device_name: Option<&str>,
) -> Result<OutputStreamHandle, DeviceError> {
    open_output_boxed_named(want, Box::new(runtime), device_name)
}

/// **cpal 输入回调的完整负载** —— 本函数就是"录音回调体"本身。
///
/// 与 [`render_callback`] 同款理由：让这条路径**在不打开设备的前提下可被判据执行**。
/// [`open_input`] 建流的闭包与判据调用**同一个**函数 ⇒ "往录音回调里多加了一点事"
/// 不再是只能靠读源码发现的事。
///
/// 监听扇出见 [`capture_callback_with_monitor`]：本函数是它 `monitor = None` 的
/// 特化 —— 没有监听抽头时两者**逐位相同**（录音环的推入一字未动）。
///
/// # 实时约束（红线 7）
///
/// 只有一行：[`yeban_record::push_input_block`] 的**无锁推入**（经
/// [`capture_callback_with_monitor`] 的录音腿）。
/// ⛔ 零分配、零锁、零阻塞 I/O、零日志。环满时它**按帧计数丢弃**，⛔ 不阻塞、⛔ 不分配。
pub fn capture_callback(sender: &mut RecordSender, data: &[f32], channels: u16) {
    let _ = capture_callback_with_monitor(sender, None, data, channels);
}

/// **cpal 输入回调的完整负载（含监听扇出）** —— [`capture_callback`] 的监听版。
///
/// 与 [`capture_callback`] 同款理由（具名函数 ⇒ 判据可直接执行）：先推录音环
/// （与 `capture_callback` **逐位相同**），再推监听抽头（生产端自己按开关门控；
/// `monitor = None` ⇒ 不推）。返回 `(录音环接受帧数, 监听抽头接受帧数)`。
///
/// 调用方是 [`open_input_on_backend`] 建流的闭包（经 [`open_input_named_monitored`] /
/// [`open_input_monitored`] 传入生产端；不传 ⇒ 与 `capture_callback` 完全相同）。
///
/// # 实时约束（红线 7）
///
/// 两路都是无锁推入（录音环 [`yeban_record::push_input_block`] ＋ 抽头
/// [`InputMonitorProducer::push`] 的两次原子读）；⛔ 零分配、零锁、零阻塞 I/O、零日志。
/// 环满时按帧计数丢弃，⛔ 不阻塞、⛔ 不分配。
pub fn capture_callback_with_monitor(
    sender: &mut RecordSender,
    monitor: Option<&mut InputMonitorProducer>,
    data: &[f32],
    channels: u16,
) -> (usize, usize) {
    crate::input_monitor::capture_callback_with_monitor(sender, monitor, data, channels)
}

/// 已打开的**输入**流句柄（录音侧）。
///
/// 与 [`OutputStreamHandle`] 同构：`stream` 一丢，回调就停 ⇒ "谁持有它"就是生命期事实。
pub struct InputStreamHandle {
    /// ⭐ **T-FIX-225 返工**：捕获流长在[音频后端线程](backend)上，句柄只持有命令通道
    /// （`cpal::Stream` 是 `!Send`，且必须在同一间 COM 公寓里启停与析构）。
    hosted: HostedStream,
    /// 打开时协商到的那台设备的显示名（控制面读，不在实时路径上）。
    device_name: String,
    negotiated: NegotiatedConfig,
    /// 本次打开的协商 trace（[`negotiate_input_traced`] 的逐步记录；
    /// 与输出侧同口径，见 [`OutputStreamHandle::negotiation_trace`]）。
    negotiation_trace: Vec<String>,
    backend_errors: Arc<BackendErrorLog>,
    /// 打开时那台设备的稳定标识（`"wasapi:{...}"`；后端不报 id 时 `None`）。
    ///
    /// ⭐ **T-FIX-538**：输入侧端点健康的两个事实源之一（另一个是"是不是默认设备"），
    /// 与 [`OutputStreamHandle`] 的 `device_id` **同一口径**。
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
    ///
    /// 只数会让这条流失去意义的三类（`DeviceChanged` / `DeviceNotAvailable` /
    /// `StreamInvalidated`）；录音侧据此更早停录，⛔ 不在这里重建流。
    #[must_use]
    pub fn endpoint_losses(&self) -> (u64, u8) {
        self.backend_errors.endpoint_losses()
    }

    /// 这条捕获流的**端点健康**（T-FIX-538；与 [`OutputStreamHandle::poll_endpoint`]
    /// 同一份判定、同一种读数）。
    ///
    /// 三个事实源与输出侧逐条相同：
    ///
    /// 1. **流自己报的失效**（[`is_endpoint_loss_kind`]）—— 最可信；
    /// 2. **系统默认端点换了**（只在打开时选的是默认设备时成立）；
    /// 3. **点名设备不见了**（输入清单里按 id 找不到）。
    ///
    /// ⚠ 本函数会枚举输入设备（有分配），所以**只在控制面 / 录音工作线程上按低频调**
    /// （`crates/yeban-app/src/record_device.rs` 的捕获看护就是那个消费方）。
    ///
    /// ⚠ **它不覆盖"帧不增长"**：本机实测（`ISS-MWWZ84O9-74AE6F`）端点失效时后端只报
    /// `XRun`（不是端点失效种类），设备 id 也还在，健康读数是 `Ok` —— 那种形态由
    /// 调用方的帧看护按"零帧持续时长"另判并触发重建。
    #[must_use]
    pub fn poll_endpoint(&self) -> EndpointHealth {
        input_endpoint_health(
            &self.backend_errors,
            self.device_id.as_deref(),
            self.opened_default,
        )
    }

    /// 端点健康的**可分离探针**（见 [`InputEndpointProbe`]）：与 [`Self::poll_endpoint`]
    /// 同一份实现，但不借用句柄 ⇒ 长命的录音源可以在持有句柄的同时读健康。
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
    ///
    /// 成功后错误回调重新计入**运行期**。
    ///
    /// # Errors
    ///
    /// 设备消失 / 流失效 → [`DeviceError::Backend`]。
    pub fn play(&self) -> Result<(), DeviceError> {
        // 阶段切换（`begin_run`）在后端线程上、紧挨着 `stream.play()` 发生，
        // 与输出侧同一口径：句柄侧不再抢先改阶段。
        self.hosted.play()
    }

    /// 暂停捕获。**先**把阶段切到关闭/停止期，再暂停。
    ///
    /// # Errors
    ///
    /// 后端不支持暂停 → [`DeviceError::Backend`]。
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
///
/// # 为什么单独一个函数而不是给 [`open_output`] 加参数
///
/// 输出与输入是**两条独立的流**：一台机器可以只有输出、只有输入、或都有；它们的
/// 采样率/通道数也**可以不同**（`negotiate_input` 已单独存在）。塞进一个函数会让
/// "没有输入设备"与"没有输出设备"这两种**排查方向完全不同**的失败混在一个错误里
/// —— 那正是 [`DeviceError::NoDefaultInputDevice`] 文档点名要避免的。
///
/// # 失败要响亮（⛔ 不是静默静音）
///
/// 拿不到设备/拿不到配置/协商失败时**一律返回 `Result` 的 `Err`**，且理由**结构化**
/// （见 [`DeviceError`]）。⛔ **绝不**"打不开就当录到静音"地返回成功 —— 那会让调用方
/// 拿到一段静音却以为录音在跑。
///
/// # Errors
///
/// - [`DeviceError::ExclusiveModeUnsupported`]：要求了独占模式；
/// - [`DeviceError::NoDefaultInputDevice`]：没有默认输入设备（本机常态）；
/// - [`DeviceError::NoSupportedInputConfigs`] / [`DeviceError::UnsupportedConfig`] /
///   [`DeviceError::UnsupportedSampleFormat`]：能力不匹配；
/// - [`DeviceError::Backend`]：后端错误（设备忙、权限、配置失效……）。
pub fn open_input(
    want: &EngineConfig,
    sender: RecordSender,
) -> Result<InputStreamHandle, DeviceError> {
    open_input_impl(want, sender, None, None)
}

/// 打开默认**输入**设备并同时把捕获到的样本扇出到监听抽头（T-FIX-2005372）。
///
/// 与 [`open_input`] 的唯一差别：`monitor = Some(生产端)` 时捕获闭包改调
/// [`capture_callback_with_monitor`] —— 录音环的推入**逐位相同**，另多一路
/// 到监听抽头的无锁推入（生产端自己按开关门控；关着时一个样本都不推）。
/// `monitor = None` ⇒ 与 [`open_input`] **逐位相同**。
///
/// # Errors
///
/// 同 [`open_input`]。
pub fn open_input_monitored(
    want: &EngineConfig,
    sender: RecordSender,
    monitor: Option<InputMonitorProducer>,
) -> Result<InputStreamHandle, DeviceError> {
    open_input_impl(want, sender, monitor, None)
}

/// ⭐ **按名打开输入设备**（T-FIX-71）：`device_name` 是用户在音频设置里
/// 选定的输入设备显示名（来自 [`enumerate_input_devices`]）。
///
/// 与 [`open_input`] 的唯一差别是选设备那一步：经 [`select_input_device`]
/// 精确命中；不在场 ⇒ [`DeviceError::NamedInputDeviceUnavailable`]
/// （点名，⛔ 不静默回退默认输入设备）。协商与建流是**同一份 impl**。
///
/// # Errors
///
/// 同 [`open_input`]，另加 [`DeviceError::NamedInputDeviceUnavailable`]。
pub fn open_input_named(
    want: &EngineConfig,
    sender: RecordSender,
    device_name: Option<&str>,
) -> Result<InputStreamHandle, DeviceError> {
    open_input_impl(want, sender, None, device_name)
}

/// ⭐ **按名打开输入设备并扇出监听抽头**（T-FIX-2005372）：`device_name` 是用户在音频设置里
/// 选定的输入设备显示名（来自 [`enumerate_input_devices`]）；`monitor = Some(生产端)` 时
/// 捕获闭包改调 [`capture_callback_with_monitor`]（录音环逐位相同，另多一路到监听抽头）。
/// `monitor = None` ⇒ 与 [`open_input_named`] **逐位相同**。
///
/// # Errors
///
/// 同 [`open_input_named`]。
pub fn open_input_named_monitored(
    want: &EngineConfig,
    sender: RecordSender,
    monitor: Option<InputMonitorProducer>,
    device_name: Option<&str>,
) -> Result<InputStreamHandle, DeviceError> {
    open_input_impl(want, sender, monitor, device_name)
}

/// [`open_input`] 与 [`open_input_named`] 的**唯一实现**：
/// `device_name == None` = 默认输入设备（现行为）；`Some(名)` = 按名精确选。
/// `monitor = Some(生产端)` 时捕获闭包改调 [`capture_callback_with_monitor`]；
/// `None` ⇒ 与今天**逐位相同**。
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
    // ⭐ 与输出侧同一条不变量：枚举、协商、`Activate`、建流、以及之后的启停与析构
    // 全部发生在**后端线程**上（那间公寓的 `IMMDeviceEnumerator` 才认得这些对象）。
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
    ///
    /// ⭐ **T-FIX-538**：与输出侧 [`StreamInfo`] 同口径 —— 判"点名设备还在不在"只能靠
    /// 打开这一刻记下的 id（名字会重、会变），⛔ 不拿显示名比。
    device_id: Option<String>,
    /// 打开时是不是用的**系统默认**输入设备（`device_name.is_none()`）。
    ///
    /// ⭐ 同样与输出侧同口径：只有"打开时就是默认"的流，系统默认端点换掉才算失效。
    opened_default: bool,
}

/// 捕获流 + 读数：流不出后端线程。
struct OpenedInput {
    stream: Hosted,
    info: InputStreamInfo,
}

/// [`open_input_impl`] 的**本体**：只在后端线程上执行（⚠ 在界面线程上调用会踩回
/// `RPC_E_CHANGED_MODE`，见模块头）。
fn open_input_on_backend(
    want: &EngineConfig,
    mut sender: RecordSender,
    mut monitor: Option<InputMonitorProducer>,
    device_name: Option<&str>,
) -> Result<OpenedInput, DeviceError> {
    let host = cpal::default_host();
    let device: Device = select_input_device(&host, device_name)?;
    // ⭐ **T-FIX-538**：与输出侧 `open_stream_on_this_thread` 同一口径 —— 打开这一刻
    // 就把"哪台设备（稳定 id）、是不是默认"记下来。之后判端点只能靠这两个数与当前读数比。
    let opened_default = device_name.is_none();
    let device_id = device.id().ok().map(|id| id.to_string());
    let device_name = device.to_string();
    let supported: Vec<SupportedStreamConfigRange> = device.supported_input_configs()?.collect();
    let (negotiated, negotiation_trace) = negotiate_input_traced(&supported, want);
    let negotiated = negotiated?;

    let stream_config = StreamConfig {
        channels: negotiated.channels,
        sample_rate: negotiated.sample_rate,
        buffer_size: negotiated.buffer_size,
    };
    let channels = negotiated.channels;
    let backend_errors = Arc::new(BackendErrorLog::new());
    let error_counter = Arc::clone(&backend_errors);

    // 数据回调：`capture_callback_with_monitor`（= 只有无锁推入 × 两路）——
    // 零分配 / 零锁 / 零 I/O / 零日志 [红线 7]。回调体是**具名函数**，见它的文档。
    // `monitor = None` 时与今天的 `capture_callback` **逐位相同**。
    let stream = device.build_input_stream::<f32, _, _>(
        stream_config,
        move |data: &[f32], _info: &cpal::InputCallbackInfo| {
            let _ = capture_callback_with_monitor(&mut sender, monitor.as_mut(), data, channels);
        },
        // 错误回调：只做原子计数与固定缓冲拷贝（零分配 / 零锁 / 零 I/O；打印禁止 [红线 7]）。
        move |error: cpal::Error| {
            error_counter.record(&error);
        },
        Some(STREAM_OPEN_TIMEOUT),
    )?;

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
/// 通行基准（人耳敏感、任何扬声器都放得出、示波/电平读数都好判）。
pub const TEST_TONE_FREQ_HZ: f64 = 1_000.0;

/// ⭐ 设备测试音的峰值电平（dBFS）：−12 dBFS —— 听得清，又离满幅足够远，
/// ⛔ 不会因为设备增益偏大就削波吓人。
pub const TEST_TONE_LEVEL_DBFS: f64 = -12.0;

/// ⭐ 设备测试音的时长（秒）：约 1 秒（够听清"响了"，不至于变成噪音折磨）。
pub const TEST_TONE_SECONDS: f64 = 1.0;

/// ⭐ **测试音回调的状态**（T-FIX-71）：构造期把相位步长与总帧数算好，
/// 回调里只推进 —— 零分配 / 零锁 / 零 I/O（红线 7，与 [`render_callback`]
/// 同纪律）。总帧数之后输出**静音**（流还开着，由持有方丢弃句柄收尾）。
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
    /// 通道数只决定回调里每帧写几份，由回调的 `channels` 参数给）。
    ///
    /// ⚠ 采样率 0 按 **1 Hz** 处理（`max(1)`）：设备协商理论上给出 0 时，除零会
    /// 让 `phase_step` 变成 `inf`、正弦值成 `NaN` 并写进输出缓冲；钳到 1 之后
    /// 至少是一条可播放（极慢）的确定性波形，⛔ 不是静音也不是 NaN。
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
/// `supported_output_configs()` 里挑一条可用的 `f32` 配置 —— 非 Windows 的
/// 默认声卡是整数格式时，测试音不再直接判死。
///
/// 选择优先级（逐级降，第一级命中即返回）：
/// 1. 默认配置已是 `f32` 且采样率非零 ⇒ 原样使用（不扰动设备默认）；
/// 2. `f32` 范围里“默认通道数 + 默认采样率”；
/// 3. 任一通道数，只要采样率落在范围内；
/// 4. 同通道数范围的最大采样率；
/// 5. 首个 `f32` 范围的最大采样率。
///
/// ⛔ 不做样本格式转换：一条 `f32` 范围都没有 ⇒
/// [`DeviceError::UnsupportedSampleFormat`]（响亮拒绝，不静默换格式）。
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
/// 具名函数 —— "往测试音里多加一点事"从此是可被判据执行的对象。
///
/// 行为：前 [`TestToneState::total_frames`] 帧输出 1 kHz 正弦（各声道同相
/// 同值），其后输出静音。⛔ 只有算术与写出：零分配、零锁、零 I/O、零日志。
pub fn test_tone_callback(state: &mut TestToneState, data: &mut [f32], channels: u16) {
    let channels = usize::from(channels.max(1));
    for frame in data.chunks_exact_mut(channels) {
        let value = if state.frames_done < state.total_frames {
            let value = state.amplitude * libm::sin(state.phase) as f32;
            state.phase += state.phase_step;
            if state.phase >= 2.0 * core::f64::consts::PI {
                state.phase -= 2.0 * core::f64::consts::PI;
            }
            value
        } else {
            0.0
        };
        state.frames_done += 1;
        frame.fill(value);
    }
}

/// 已打开的**测试音**流句柄（T-FIX-71）：持有它 = 测试音流在场；
/// 丢弃它 = 流停（测试音播完后由持有方丢弃收尾）。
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
    ///
    /// ⚠ 与引擎流同一条纪律：**先 `begin_run()` 再 `play()`**。错误读数的
    /// 运行/停止期分档在 `begin_run` 里翻牌；漏掉它，测试音冒出的后端错误会被
    /// 记进"关闭/停止期"，与引擎流的口径对不上。
    ///
    /// # Errors
    ///
    /// 后端拒绝启动 → [`DeviceError::Backend`]。
    pub fn play(&self) -> Result<(), DeviceError> {
        self.backend_errors.begin_run();
        self.hosted.play()
    }
}

/// ⭐ **在指定（或默认）输出设备上打开一条测试音流**（T-FIX-71，Logic 口径
/// 的「播放测试音」引擎段）。
///
/// 配置口径：优先用设备的**默认输出配置**（采样率/通道数/格式），⛔ 不走工程
/// 协商 —— 测试音要测的是"这台设备本身通不通"，与工程采样率无关。
/// 默认配置不是 `f32` 时（非 Windows 的整数格式声卡），从设备支持列表里挑
/// 一条 `f32` 配置（[`select_test_tone_config`]，T-FIX-2004537）；一条 `f32`
/// 配置都没有 ⇒ [`DeviceError::UnsupportedSampleFormat`]（响亮拒绝，
/// ⛔ 不静默换格式）。指定的设备不在场 ⇒
/// [`DeviceError::NamedOutputDeviceUnavailable`]（点名，⛔ 不回退默认）。
///
/// 返回的句柄**还没在播**：调用方 `play()` 后测试音开始，约
/// [`TEST_TONE_SECONDS`] 秒后回调自动转静音，调用方丢弃句柄即收尾。
///
/// # Errors
///
/// - [`DeviceError::NoDefaultOutputDevice`] / [`DeviceError::NamedOutputDeviceUnavailable`]：选设备失败；
/// - [`DeviceError::UnsupportedSampleFormat`]：默认配置不是 `f32` 且设备没有任何 `f32` 支持配置；
/// - [`DeviceError::Backend`]：读配置 / 枚举配置 / 建流被后端拒绝。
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
///
/// 与 cpal 腿的两点差别，都是"自研腿能做的更少假设"：
///
/// 1. 混音格式不是 f32（16/24/32 位整数）时**不再拒绝**：设备侧换算已在
///    [`wasapi_output`] 的 `write_frames` 一处完成，测试音照样放得出来。
///    ⇒ 这条赢回的能力是"16 位共享模式设备也能测"。
/// 2. 配置口径仍是**设备混音格式**（采样率/通道数随设备），⛔ 不走工程协商 ——
///    测试音测的是"这台设备本身通不通"。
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
///
/// 用途：
///
/// - CI / 无声卡环境下的端到端回调路径覆盖（事件出队 → 快照切换 → 电平上报 → 退役入队）；
/// - 离线/无头场景下驱动引擎（例如单元测试与 MCP 的无音频模式）；
/// - 与真实回调的差异被压到最小：唯一不同是"谁来推进缓冲区"。
///
/// 交错暂存的容量**按协商到的通道数在构造期一次算好**（`DEFAULT_BLOCK_FRAMES ×
/// channels`）。此前它是常量 2 声道（`DEFAULT_BLOCK_FRAMES * 2` = 256 样本），而
/// `render` 按协商通道数去切它 ⇒ `negotiated.channels >= 3` 时是一次越界 panic
/// （`range end index 384 out of range for slice of length 256`）；可达性由判据
/// `negotiate_accepts_wider_channel_count_when_stereo_is_unavailable` 证明
/// （`negotiate` 会返回 4 声道，[`Self::new`] 收下它）。
///
/// ⚠ 分配只发生在 [`Self::new`]（无设备宿主，不在音频回调里）；`render` 逐量子
/// 只切片、零分配。
pub struct NullBackend {
    runtime: EngineRuntime,
    negotiated: NegotiatedConfig,
    interleaved: Box<[f32]>,
    frames_rendered: u64,
}

impl NullBackend {
    /// 组装一个无设备宿主。
    ///
    /// 交错暂存的容量按**协商通道数**算：`DEFAULT_BLOCK_FRAMES × channels`。
    /// 通道数 0 按 1 处理（与 `render` 的 `channels.max(1)` 同口径）。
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
    ///
    /// "同路径"是**字面**的：本函数经 [`render_callback`] 调 `process_quantum`，
    /// 与 cpal 建流的闭包是同一个函数。
    pub fn render(&mut self, frames: usize) -> EngineStats {
        let channels = usize::from(self.negotiated.channels.max(1));
        let mut remaining = frames;
        while remaining > 0 {
            let quantum = remaining.min(DEFAULT_BLOCK_FRAMES);
            let samples = quantum * channels;
            // 容量 = `DEFAULT_BLOCK_FRAMES × channels`（构造期算好），而
            // `quantum ≤ DEFAULT_BLOCK_FRAMES` ⇒ `samples` 恒在容量内。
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
