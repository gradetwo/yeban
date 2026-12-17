//! `midir` 真实接线：端口枚举 → 定长事件 → 预分配无锁环 → 960 PPQ Tick [`ADR-0006`]。

use crate::ticks_from_origin_us;
use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// ⭐ 环的默认容量（⭐ 事件条数，⭐ 与 `ring.rs::DEFAULT_EVENT_CAPACITY` 同量级）。
pub const DEFAULT_EVENT_CAPACITY: usize = 1024;

/// ⭐ 一个 MIDI 输入端口（⭐ **非实时路径** ⇒ 允许分配，[`ADR-0006`] D3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiPortInfo {
    /// `midir` 端口列表里的下标（⭐ 连接时用它定位端口）。
    pub index: usize,
    /// 端口名（⭐ 由 `midir` 给出，⭐ 已尽力转成 `String`）。
    pub name: String,
}

/// ⭐ **定长**的 MIDI 事件（⭐ `Copy` ⇒ 环里没有所有权、⭐ 无 `Drop`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiEvent {
    /// ⭐ `midir` 的**原始**时间戳（微秒，⭐ ⛔ 不是本机 `Instant`）。
    pub timestamp_us: u64,
    /// 状态字节（⭐ 含通道号的低 4 位）。
    pub status: u8,
    /// 第一个数据字节（⭐ 无数据字节时为 0）。
    pub data1: u8,
    /// 第二个数据字节（⭐ 无第二个数据字节时为 0）。
    pub data2: u8,
}

impl MidiEvent {
    /// ⭐ 由**状态字节**判断这条消息有多少个数据字节（⭐ 定长三字节的填充规则）。
    #[must_use]
    pub const fn data_bytes_expected(status: u8) -> Option<usize> {
        match status {
            0x80..=0xBF | 0xE0..=0xEF => Some(2),
            0xC0..=0xDF => Some(1),
            0xF8 | 0xFA..=0xFC | 0xFE | 0xFF => Some(0),
            _ => None,
        }
    }

    /// ⭐ 由一条**字节消息**组装定长事件（⭐ 纯函数、⭐ **零分配**）。
    #[must_use]
    pub fn from_message(timestamp_us: u64, message: &[u8]) -> Option<Self> {
        let status = *message.first()?;
        let expected = Self::data_bytes_expected(status)?;
        if message.len() != expected + 1 {
            return None;
        }
        if message[1..].iter().any(|&byte| byte >= 0x80) {
            return None;
        }
        Some(Self {
            timestamp_us,
            status,
            data1: *message.get(1).unwrap_or(&0),
            data2: *message.get(2).unwrap_or(&0),
        })
    }

    /// ⭐ 换算成**相对会话起点**的 960 PPQ Tick（[`MODEL-AST-001`]）。
    #[must_use]
    pub fn ticks_from(&self, origin_us: u64, bpm: f64) -> u64 {
        ticks_from_origin_us(self.timestamp_us, origin_us, bpm)
    }
}

/// ⭐ 生产者侧（⭐ **`midir` 回调线程**持有；⭐ 推送路径零分配／零锁／永不阻塞）。
pub struct MidiEventSender {
    producer: rtrb::Producer<MidiEvent>,
    dropped_events: u64,
    unsupported_messages: u64,
    running_status: Option<u8>,
    /// ⭐ T-FIX-1016：跨回调的 SysEx 状态（⭐ 分片 SysEx 只在起始计一次不承载）。
    in_sysex: bool,
    /// ⭐ T-FIX-1016：SysEx 未结束时遇到新状态字节的 resync 次数（⭐ 响亮计数）。
    sysex_resyncs: u64,
    /// ⭐ 与**接收侧共享**的不承载计数（⭐ 回调里只做一次 `fetch_add` ⇒ 零分配/无锁/无 I/O）。
    unsupported_shared: Arc<AtomicU64>,
    /// ⭐ 与**接收侧共享**的**环满丢弃**计数（⭐ 同一形状：⭐ 一次 `fetch_add`）。
    dropped_shared: Arc<AtomicU64>,
}

impl MidiEventSender {
    /// ⭐ 环容量（⭐ 事件条数）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.producer.buffer().capacity()
    }

    /// ⭐ 还能放几条（⭐ 读数，⭐ 非实时路径用）。
    #[must_use]
    pub fn free_slots(&self) -> usize {
        self.producer.slots()
    }

    /// ⭐ **按事件推送**（⭐ 整事件原子 ⇒ ⛔ 不留半条；⭐ 环满 ⇒ 计数 +1 并**立刻**返回 `false`）。
    pub fn push(&mut self, event: MidiEvent) -> bool {
        match self.producer.push(event) {
            Ok(()) => true,
            Err(_full) => {
                self.dropped_events = self.dropped_events.saturating_add(1);
                let _ = self.dropped_shared.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// ⭐ **被丢弃的事件条数**（⭐ 单位 = 事件，⛔ 不是字节、⛔ 不是"半条"）。
    #[must_use]
    pub const fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    /// ⭐ T-FIX-1016：SysEx 未结束时遇到新状态字节而按 MIDI 规范 resync 的次数。
    #[must_use]
    pub const fn sysex_resyncs(&self) -> u64 {
        self.sysex_resyncs
    }

    /// ⭐ **不承载的消息条数**（⭐ 系统专用/可变长 ⇒ ⭐ 登记，⛔ 不静默丢弃）。
    #[must_use]
    pub const fn unsupported_messages(&self) -> u64 {
        self.unsupported_messages
    }

    fn record_unsupported(&mut self) {
        self.unsupported_messages = self.unsupported_messages.saturating_add(1);
        let _ = self.unsupported_shared.fetch_add(1, Ordering::Relaxed);
    }

    fn handle_realtime_byte(&mut self, timestamp_us: u64, byte: u8) {
        if MidiEvent::data_bytes_expected(byte) == Some(0) {
            let _accepted = self.push(MidiEvent {
                timestamp_us,
                status: byte,
                data1: 0,
                data2: 0,
            });
        } else {
            self.record_unsupported();
        }
    }

    /// ⭐ **模拟回调体**：⭐ 由 `(timestamp_us, &[u8])` 推进环 —— 与真实 `midir` 回调
    pub fn handle_message(&mut self, timestamp_us: u64, message: &[u8]) {
        if message.is_empty() {
            self.record_unsupported();
            return;
        }
        let mut idx = 0_usize;
        while idx < message.len() {
            let byte = message[idx];
            if byte >= 0xF8 {
                self.handle_realtime_byte(timestamp_us, byte);
                idx += 1;
                continue;
            }
            if self.in_sysex {
                if byte == 0xF7 {
                    self.in_sysex = false;
                    idx += 1;
                    continue;
                }
                if byte < 0x80 {
                    idx += 1;
                    continue;
                }
                self.in_sysex = false;
                self.sysex_resyncs = self.sysex_resyncs.saturating_add(1);
                continue;
            }
            if byte == 0xF0 {
                self.running_status = None;
                self.in_sysex = true;
                self.record_unsupported();
                idx += 1;
                continue;
            }
            if byte >= 0xF0 {
                self.running_status = None;
                self.record_unsupported();
                idx += 1;
                let common_data = match byte {
                    0xF1 | 0xF3 => 1_usize,
                    0xF2 => 2_usize,
                    _ => 0_usize,
                };
                for _ in 0..common_data {
                    if idx < message.len() && message[idx] < 0x80 {
                        idx += 1;
                    } else {
                        break;
                    }
                }
                continue;
            }

            let status = if byte >= 0x80 {
                self.running_status = Some(byte);
                idx += 1;
                byte
            } else if let Some(active) = self.running_status {
                active
            } else {
                self.record_unsupported();
                while idx < message.len() && message[idx] < 0x80 {
                    idx += 1;
                }
                continue;
            };

            let Some(expected) = MidiEvent::data_bytes_expected(status) else {
                self.running_status = None;
                self.record_unsupported();
                continue;
            };
            let mut data = [0_u8; 2];
            let mut count = 0_usize;
            let mut failed = false;
            while count < expected {
                if idx >= message.len() {
                    failed = true;
                    break;
                }
                let next = message[idx];
                if next >= 0xF8 {
                    self.handle_realtime_byte(timestamp_us, next);
                    idx += 1;
                } else if next >= 0x80 {
                    failed = true;
                    break;
                } else {
                    data[count] = next;
                    count += 1;
                    idx += 1;
                }
            }
            if failed {
                self.record_unsupported();
            } else {
                let _accepted = self.push(MidiEvent {
                    timestamp_us,
                    status,
                    data1: data[0],
                    data2: data[1],
                });
            }
        }
    }
}

/// ⭐ 消费者侧（⭐ **控制侧线程**持有；⭐ 非实时路径）。
pub struct MidiEventReceiver {
    consumer: rtrb::Consumer<MidiEvent>,
    /// ⭐ 与**发送侧共享**的不承载计数（⭐ 建在 `event_channel`，⭐ 见上）。
    unsupported_shared: Arc<AtomicU64>,
    /// ⭐ 与**发送侧共享**的**环满丢弃**计数（⭐ 同一形状）。
    dropped_shared: Arc<AtomicU64>,
}

impl MidiEventReceiver {
    /// ⭐ 环容量（⭐ 事件条数）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.consumer.buffer().capacity()
    }

    /// ⭐ 当前可弹出几条。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.consumer.slots()
    }

    /// ⭐ **不承载的消息条数**（⭐ 由回调侧 `fetch_add` 累加 ⇒ ⭐ **控制侧可读**）。
    #[must_use]
    pub fn unsupported_messages(&self) -> u64 {
        self.unsupported_shared.load(Ordering::Relaxed)
    }

    /// ⭐ **被丢弃的事件条数**（⭐ 由发送侧在**环满**时 `fetch_add` 累加 ⇒ ⭐ **控制侧可读**）。
    #[must_use]
    pub fn dropped_events(&self) -> u64 {
        self.dropped_shared.load(Ordering::Relaxed)
    }

    /// ⭐ 弹出**一条完整**事件（⭐ 整事件原子 ⇒ ⛔ 看不到半条）。
    pub fn pop(&mut self) -> Option<MidiEvent> {
        self.consumer.pop().ok()
    }
}

/// ⭐ 建一对（生产者，消费者）—— ⭐ **环在此一次性分配**（⭐ 之后推送/弹出 ⛔ 不再分配）。
#[must_use]
pub fn event_channel(capacity: usize) -> (MidiEventSender, MidiEventReceiver) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity);
    let unsupported_shared = Arc::new(AtomicU64::new(0));
    let dropped_shared = Arc::new(AtomicU64::new(0));
    (
        MidiEventSender {
            producer,
            dropped_events: 0,
            unsupported_messages: 0,
            running_status: None,
            in_sysex: false,
            sysex_resyncs: 0,
            unsupported_shared: Arc::clone(&unsupported_shared),
            dropped_shared: Arc::clone(&dropped_shared),
        },
        MidiEventReceiver {
            consumer,
            unsupported_shared,
            dropped_shared,
        },
    )
}

/// ⭐ **`RSK-22` 的抖动读数**（⭐ ⚠️ **临时口径，待裁**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JitterReading {
    /// 样本量（⭐ 单位 = 样本条数）。
    pub n: usize,
    /// 中位偏差（⭐ 单位 = Tick）。
    pub p50: u64,
    /// 99 分位偏差（⭐ 单位 = Tick）。
    pub p99: u64,
    /// 最大偏差（⭐ 单位 = Tick）。
    pub max: u64,
}

/// ⭐ 由一串**偏差读数**（⭐ 单位 = Tick）算 [`JitterReading`]（⭐ 纯函数、⭐ 可无声卡判定）。
#[must_use]
pub fn jitter_reading(deviations_ticks: &[u64]) -> JitterReading {
    if deviations_ticks.is_empty() {
        return JitterReading {
            n: 0,
            p50: 0,
            p99: 0,
            max: 0,
        };
    }
    let mut sorted = deviations_ticks.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let at = |numerator: usize, denominator: usize| -> u64 {
        let rank = (n * numerator).div_ceil(denominator).max(1);
        sorted[rank.min(n) - 1]
    };
    JitterReading {
        n,
        p50: at(1, 2),
        p99: at(99, 100),
        max: sorted[n - 1],
    }
}

/// ⭐ 输入侧的失败面（⭐ ⛔ 不 panic：⭐ 无声卡/无端口 ⇒ 空 `Vec`，⭐ 见 [`enumerate_input_ports`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiInputError {
    /// ⭐ `midir` 自身初始化失败（⭐ 例：⭐ 宿主不可用）。
    HostUnavailable(String),
    /// ⭐ 端口下标越界（⭐ 例：⭐ 枚举之后设备被拔掉）。
    NoSuchPort {
        /// 请求的下标。
        index: usize,
    },
    /// ⭐ 连接失败（⭐ `midir` 的原因）。
    ConnectFailed(String),
    /// ⭐ T-FIX-1016：按名建连时找不到该端口（⭐ 热插拔后最常见）。
    PortNotFound {
        /// 请求的端口名。
        name: String,
    },
    /// ⭐ T-FIX-1016：按名建连时同名端口多于一个（⭐ 无法稳定区分 ⇒ ⛔ 不猜）。
    AmbiguousPort {
        /// 请求的端口名。
        name: String,
        /// 匹配到的端口数。
        matches: usize,
    },
    /// ⭐ T-FIX-1016：会话探测到端口已消失（⭐ 需要调用方决定是否重连）。
    Disconnected {
        /// 会话持有的端口名。
        name: String,
    },
}

impl core::fmt::Display for MidiInputError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::HostUnavailable(reason) => write!(f, "MIDI 宿主不可用: {reason}"),
            Self::NoSuchPort { index } => write!(f, "没有下标为 {index} 的 MIDI 输入端口"),
            Self::ConnectFailed(reason) => write!(f, "连接 MIDI 输入端口失败: {reason}"),
            Self::PortNotFound { name } => write!(f, "找不到名为 {name} 的 MIDI 输入端口"),
            Self::AmbiguousPort { name, matches } => {
                write!(
                    f,
                    "名为 {name} 的 MIDI 输入端口有 {matches} 个，无法稳定区分"
                )
            }
            Self::Disconnected { name } => write!(f, "MIDI 输入端口 {name} 已断开"),
        }
    }
}

impl std::error::Error for MidiInputError {}

/// 隐藏子进程标记环境变量（仅 Windows 隔离枚举路径使用）。
#[doc(hidden)]
#[cfg(feature = "midi-input")]
pub const ENUM_CHILD_ENV: &str = "YEBAN_MIDI_INPUT_ENUM_CHILD";

/// 隐藏子进程开关（仅 Windows 隔离枚举路径使用，不出现在 `--help`）。
#[doc(hidden)]
#[cfg(feature = "midi-input")]
pub const ENUM_CHILD_SWITCH: &str = "--internal-midi-input-enum";

/// 直接在当前进程内向 `midir`/WinMM 枚举输入端口（非实时路径，允许分配）。
///
/// Windows 的长寿命 GUI 进程里 WinMM 的 `midiInGetNumDevs`/`midiInGetDevCapsW`
/// 会缓存设备表（热插拔后数秒仍返回旧设备），因此普通调用方必须用
/// [`enumerate_input_ports`]；这里只供短命枚举子进程或非 Windows 平台使用。
#[cfg(feature = "midi-input")]
pub fn enumerate_input_ports_in_process() -> Result<Vec<MidiPortInfo>, MidiInputError> {
    let mut host = midir::MidiInput::new("yeban-midi-io")
        .map_err(|error| MidiInputError::HostUnavailable(error.to_string()))?;
    host.ignore(midir::Ignore::None);
    Ok(host
        .ports()
        .iter()
        .enumerate()
        .map(|(index, port)| MidiPortInfo {
            index,
            name: host
                .port_name(port)
                .unwrap_or_else(|_| "<无法读取端口名>".to_owned()),
        })
        .collect())
}

/// ⭐ **枚举输入端口**（⭐ 非实时路径 ⇒ 允许分配）。
///
/// Windows 上通过复用当前可执行文件的隐藏子进程枚举，绕开长寿命进程内
/// WinMM 的设备表缓存；子进程失败/超时返回 [`MidiInputError::HostUnavailable`]，
/// 由调用方响亮报错（不静默回退陈旧列表）。非 Windows 平台行为不变。
#[cfg(all(feature = "midi-input", windows))]
pub fn enumerate_input_ports() -> Result<Vec<MidiPortInfo>, MidiInputError> {
    windows_enum::enumerate_isolated()
}

/// ⭐ **枚举输入端口**（⭐ 非实时路径 ⇒ 允许分配）。
#[cfg(all(feature = "midi-input", not(windows)))]
pub fn enumerate_input_ports() -> Result<Vec<MidiPortInfo>, MidiInputError> {
    enumerate_input_ports_in_process()
}

/// 隐藏子进程入口：按 NUL 分隔把当前进程内的 WinMM 枚举结果写到 stdout。
///
/// 不向 stderr/stdout 打印任何其他内容，错误走 `Err` 由父进程非零退出码感知。
#[doc(hidden)]
#[cfg(all(feature = "midi-input", windows))]
pub fn run_enum_child() -> Result<(), MidiInputError> {
    use std::io::Write as _;
    let ports = enumerate_input_ports_in_process()?;
    let mut stdout = std::io::stdout().lock();
    for port in ports {
        stdout
            .write_all(port.name.as_bytes())
            .and_then(|()| stdout.write_all(&[0]))
            .map_err(|error| {
                MidiInputError::HostUnavailable(format!("failed to write MIDI port list: {error}"))
            })?;
    }
    stdout.flush().map_err(|error| {
        MidiInputError::HostUnavailable(format!("failed to flush MIDI port list output: {error}"))
    })
}

/// ⭐ 一次**已连接**的输入会话（⭐ 持有 `midir` 的连接 ⇒ 掉线即关闭端口）。
#[cfg(feature = "midi-input")]
pub struct MidiInputSession {
    origin_us: u64,
    /// ⭐ T-FIX-1016：建连时的端口名（⭐ 稳定身份；重连/探测都按它匹配）。
    port_name: String,
    /// ⭐ T-FIX-1016：建连时的端口下标（⭐ 只作读数，⛔ 不用于重连）。
    port_index: usize,
    /// ⭐ T-FIX-1016：建连时的事件环容量（⭐ 重连时原样复用）。
    capacity: usize,
    #[expect(
        dead_code,
        reason = "RAII 句柄：只为保持端口打开而持有，本 crate 刻意不读它"
    )]
    connection: midir::MidiInputConnection<()>,
    receiver: MidiEventReceiver,
}

#[cfg(feature = "midi-input")]
impl MidiInputSession {
    /// ⭐ **显式记录**的换算基准（微秒）—— ⭐ `midir` 原始时间戳的会话起点。
    #[must_use]
    pub const fn origin_us(&self) -> u64 {
        self.origin_us
    }

    /// ⭐ T-FIX-1016：会话的稳定端口名。
    #[must_use]
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// ⭐ T-FIX-1016：建连时的下标（⭐ 仅供读数；热插拔后可能已漂移）。
    #[must_use]
    pub const fn port_index(&self) -> usize {
        self.port_index
    }

    /// ⭐ T-FIX-1016：探测同名端口当前是否还在（⭐ 控制侧调用，允许分配）。
    #[must_use]
    pub fn presence(&self) -> PortPresence {
        let ports = enumerate_input_ports().unwrap_or_default();
        probe_port(&ports, &self.port_name)
    }

    /// ⭐ T-FIX-1016：按**端口名**重连（⭐ 控制侧调用）。
    pub fn reconnect(&mut self, origin_us: u64) -> Result<(), MidiInputError> {
        let session = open_input_by_name(&self.port_name, origin_us, self.capacity)?;
        *self = session;
        Ok(())
    }

    /// ⭐ 消费者侧（⭐ 控制侧线程用它排空事件）。
    #[must_use]
    pub fn receiver(&mut self) -> &mut MidiEventReceiver {
        &mut self.receiver
    }

    /// ⭐ 弹出**一条完整**事件（⭐ 便捷转发）。
    pub fn pop(&mut self) -> Option<MidiEvent> {
        self.receiver.pop()
    }

    /// ⭐ **不承载的消息条数**（⭐ 转发到接收侧的共享计数）。
    #[must_use]
    pub fn unsupported_messages(&self) -> u64 {
        self.receiver.unsupported_messages()
    }

    /// ⭐ **被丢弃的事件条数**（⭐ 转发到接收侧的共享计数；⭐ 与
    #[must_use]
    pub fn dropped_events(&self) -> u64 {
        self.receiver.dropped_events()
    }
}

/// ⭐ **连接一个输入端口**（⭐ feature `midi-input` 之下）。
#[cfg(feature = "midi-input")]
pub fn open_input(
    index: usize,
    origin_us: u64,
    capacity: usize,
) -> Result<MidiInputSession, MidiInputError> {
    let mut host = midir::MidiInput::new("yeban-midi-io")
        .map_err(|error| MidiInputError::HostUnavailable(error.to_string()))?;
    host.ignore(midir::Ignore::None);
    let ports = host.ports();
    let port = ports
        .get(index)
        .ok_or(MidiInputError::NoSuchPort { index })?
        .clone();
    let name = host
        .port_name(&port)
        .unwrap_or_else(|_| "<无法读取端口名>".to_owned());
    connect_port(host, &port, index, name, origin_us, capacity)
}

/// ⭐ T-FIX-1016：**按端口名**建连（⭐ 稳定身份；热插拔后下标漂移也不受影响）。
#[cfg(feature = "midi-input")]
pub fn open_input_by_name(
    name: &str,
    origin_us: u64,
    capacity: usize,
) -> Result<MidiInputSession, MidiInputError> {
    let mut host = midir::MidiInput::new("yeban-midi-io")
        .map_err(|error| MidiInputError::HostUnavailable(error.to_string()))?;
    host.ignore(midir::Ignore::None);
    let ports = host.ports();
    let infos: Vec<MidiPortInfo> = ports
        .iter()
        .enumerate()
        .map(|(index, port)| MidiPortInfo {
            index,
            name: host
                .port_name(port)
                .unwrap_or_else(|_| "<无法读取端口名>".to_owned()),
        })
        .collect();
    let index = locate_port_by_name(&infos, name)?;
    let port = ports[index].clone();
    connect_port(host, &port, index, name.to_owned(), origin_us, capacity)
}

/// ⭐ T-FIX-1016：一次建连的公共尾部（⭐ 记下端口名/下标/容量做稳定身份）。
#[cfg(feature = "midi-input")]
fn connect_port(
    host: midir::MidiInput,
    port: &midir::MidiInputPort,
    index: usize,
    name: String,
    origin_us: u64,
    capacity: usize,
) -> Result<MidiInputSession, MidiInputError> {
    let (mut sender, receiver) = event_channel(capacity);
    let connection = host
        .connect(
            port,
            "yeban-midi-io",
            move |timestamp_us, message, _| sender.handle_message(timestamp_us, message),
            (),
        )
        .map_err(|error| MidiInputError::ConnectFailed(error.to_string()))?;
    Ok(MidiInputSession {
        origin_us,
        port_name: name,
        port_index: index,
        capacity,
        connection,
        receiver,
    })
}

/// ⭐ T-FIX-1016：端口的存在性（⭐ 控制侧探测结果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortPresence {
    /// 恰好一个同名端口（下标）。
    Present {
        /// 端口下标。
        index: usize,
    },
    /// 一个都没有。
    Missing,
    /// 同名端口多于一个（无法稳定区分）。
    Ambiguous {
        /// 匹配到的端口数。
        matches: usize,
    },
}

/// ⭐ T-FIX-1016：在端口快照里**按名字**定位；唯一命中才返回下标。
pub fn locate_port_by_name(ports: &[MidiPortInfo], name: &str) -> Result<usize, MidiInputError> {
    let mut matches = ports
        .iter()
        .enumerate()
        .filter(|(_, port)| port.name == name);
    let Some((index, _)) = matches.next() else {
        return Err(MidiInputError::PortNotFound {
            name: name.to_owned(),
        });
    };
    let count = 1 + matches.count();
    if count > 1 {
        return Err(MidiInputError::AmbiguousPort {
            name: name.to_owned(),
            matches: count,
        });
    }
    Ok(index)
}

/// ⭐ T-FIX-1016：探测某名字的端口当前是否还在（⭐ 控制侧，允许分配）。
#[must_use]
pub fn probe_port(ports: &[MidiPortInfo], name: &str) -> PortPresence {
    let mut hits = ports
        .iter()
        .enumerate()
        .filter(|(_, port)| port.name == name);
    let Some((index, _)) = hits.next() else {
        return PortPresence::Missing;
    };
    let count = 1 + hits.count();
    if count > 1 {
        PortPresence::Ambiguous { matches: count }
    } else {
        PortPresence::Present { index }
    }
}

/// MIDI 实时时钟与走带同步消息（`0xF8` / `0xFA` / `0xFB` / `0xFC`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiClockMessage {
    /// `0xF8`：24 PPQN 节拍脉冲。
    TimingClock,
    /// `0xFA`：从头开始播放。
    Start,
    /// `0xFB`：从当前位置继续播放。
    Continue,
    /// `0xFC`：停止播放。
    Stop,
}

impl MidiClockMessage {
    /// 从原始 MIDI 状态字节识别实时时钟/走带消息。
    #[must_use]
    pub const fn from_status(status: u8) -> Option<Self> {
        match status {
            0xF8 => Some(Self::TimingClock),
            0xFA => Some(Self::Start),
            0xFB => Some(Self::Continue),
            0xFC => Some(Self::Stop),
            _ => None,
        }
    }
}

/// 零分配 24-PPQN 外部 MIDI 时钟同步跟踪器（平滑 BPM）。
#[derive(Debug, Clone)]
pub struct MidiClockTracker {
    last_clock_us: Option<u64>,
    smoothed_bpm: Option<f64>,
}

impl Default for MidiClockTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiClockTracker {
    /// 构造空闲状态的 MIDI 时钟跟踪器。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_clock_us: None,
            smoothed_bpm: None,
        }
    }

    /// 喂入一条 `MidiEvent`；若为时钟/走带消息则更新内部状态并返回消息类型。
    pub fn observe(&mut self, event: MidiEvent) -> Option<MidiClockMessage> {
        let msg = MidiClockMessage::from_status(event.status)?;
        match msg {
            MidiClockMessage::Start | MidiClockMessage::Stop => {
                self.last_clock_us = None;
            }
            MidiClockMessage::Continue => {}
            MidiClockMessage::TimingClock => {
                if let Some(prev) = self.last_clock_us {
                    let dt = event.timestamp_us.saturating_sub(prev);
                    // 合理区间：5 BPM (~500_000 us/pulse) 到 625 BPM (~4_000 us/pulse)
                    if (4_000..=500_000).contains(&dt) {
                        let inst_bpm = 60_000_000.0 / (24.0 * dt as f64);
                        self.smoothed_bpm = Some(match self.smoothed_bpm {
                            Some(prev_bpm) => prev_bpm * 0.85 + inst_bpm * 0.15,
                            None => inst_bpm,
                        });
                    }
                }
                self.last_clock_us = Some(event.timestamp_us);
            }
        }
        Some(msg)
    }

    /// 平滑后的外部时钟 BPM（收到至少两个脉冲后有效）。
    #[must_use]
    pub const fn bpm(&self) -> Option<f64> {
        self.smoothed_bpm
    }
}

#[cfg(all(feature = "midi-input", windows))]
mod windows_enum {
    use std::ffi::OsStr;
    use std::io::Read as _;
    use std::os::windows::process::CommandExt as _;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{ENUM_CHILD_ENV, ENUM_CHILD_SWITCH, MidiInputError, MidiPortInfo};

    /// 子进程枚举的超时上限：冷启动一次短命进程通常 < 1s，留足余量；
    /// 超时则 kill 并响亮报错，绝不返回旧列表冒充刷新成功。
    const ENUM_CHILD_TIMEOUT: Duration = Duration::from_secs(5);
    /// Windows `CREATE_NO_WINDOW`：子进程不闪控制台窗口。
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub(super) fn enumerate_isolated() -> Result<Vec<MidiPortInfo>, MidiInputError> {
        let exe = std::env::current_exe().map_err(|error| {
            MidiInputError::HostUnavailable(format!(
                "cannot resolve current executable path for MIDI enumeration child: {error}"
            ))
        })?;
        let args = [OsStr::new(ENUM_CHILD_SWITCH)];
        let names = run_enum_process(&exe, &args, ENUM_CHILD_TIMEOUT)?;
        Ok(names
            .into_iter()
            .enumerate()
            .map(|(index, name)| MidiPortInfo { index, name })
            .collect())
    }

    /// 启动短命枚举子进程并收集 NUL 分隔端口名；失败、超时、输出畸形都返回
    /// `HostUnavailable`（调用方会转成可见错误，不静默）。
    fn run_enum_process(
        program: &Path,
        args: &[&OsStr],
        timeout: Duration,
    ) -> Result<Vec<String>, MidiInputError> {
        let mut command = Command::new(program);
        command
            .args(args)
            .env(ENUM_CHILD_ENV, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = command.spawn().map_err(|error| {
            MidiInputError::HostUnavailable(format!(
                "failed to spawn MIDI port enumeration child ({}): {error}",
                program.display()
            ))
        })?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_status)) => break,
                Ok(None) if started.elapsed() >= timeout => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(MidiInputError::HostUnavailable(format!(
                        "MIDI port enumeration child timed out after {} ms; retry refresh",
                        timeout.as_millis()
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(MidiInputError::HostUnavailable(format!(
                        "failed to wait for MIDI port enumeration child: {error}"
                    )));
                }
            }
        }
        let output = read_child_output(&mut child).map_err(|error| {
            MidiInputError::HostUnavailable(format!(
                "failed to read MIDI port enumeration child output: {error}"
            ))
        })?;
        if !output.status.success() {
            let code = output
                .status
                .code()
                .map_or_else(|| output.status.to_string(), |code| code.to_string());
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            let detail = if detail.is_empty() {
                "<no stderr output>"
            } else {
                detail
            };
            return Err(MidiInputError::HostUnavailable(format!(
                "MIDI port enumeration child failed (exit code {code}): {detail}"
            )));
        }
        parse_enum_child_stdout(&output.stdout).map_err(|error| {
            MidiInputError::HostUnavailable(format!(
                "invalid MIDI port enumeration child output: {error}"
            ))
        })
    }

    fn read_child_output(child: &mut Child) -> std::io::Result<std::process::Output> {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        if let Some(mut pipe) = child.stdout.take() {
            pipe.read_to_end(&mut stdout)?;
        }
        if let Some(mut pipe) = child.stderr.take() {
            pipe.read_to_end(&mut stderr)?;
        }
        let status = child.wait()?;
        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    }

    /// 解析 NUL 分隔的端口名；空输出 = 0 个端口，缺结尾 NUL / 非法 UTF-8 都是错误。
    fn parse_enum_child_stdout(bytes: &[u8]) -> Result<Vec<String>, String> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        let Some((&0u8, body)) = bytes.split_last() else {
            return Err("missing trailing NUL delimiter".to_owned());
        };
        body.split(|&byte| byte == 0)
            .map(|chunk| {
                std::str::from_utf8(chunk)
                    .map(str::to_owned)
                    .map_err(|error| format!("port name is not valid UTF-8: {error}"))
            })
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parse_enum_child_stdout_roundtrips_nul_separated_names() {
            assert_eq!(parse_enum_child_stdout(b"").unwrap(), Vec::<String>::new());
            assert_eq!(
                parse_enum_child_stdout(b"A Port\0Yeban Second\0").unwrap(),
                vec!["A Port".to_owned(), "Yeban Second".to_owned()]
            );
        }

        #[test]
        fn parse_enum_child_stdout_rejects_truncated_or_non_utf8() {
            let missing_nul = parse_enum_child_stdout(b"Port").unwrap_err();
            assert!(missing_nul.contains("NUL"), "{missing_nul}");
            let bad_utf8 = parse_enum_child_stdout(b"\xFF\0").unwrap_err();
            assert!(bad_utf8.contains("UTF-8"), "{bad_utf8}");
        }

        #[test]
        fn nonzero_child_exit_is_loud_and_includes_stderr() {
            let cmd = std::env::var_os("COMSPEC")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe"));
            let script = OsStr::new("echo helper boom 1>&2 & exit /b 7");
            let error = run_enum_process(&cmd, &[OsStr::new("/C"), script], Duration::from_secs(5))
                .expect_err("non-zero exit must fail loudly");
            let MidiInputError::HostUnavailable(message) = error else {
                panic!("unexpected error variant: {error:?}");
            };
            assert!(message.contains("退出码 7"), "{message}");
            assert!(message.contains("helper boom"), "{message}");
        }

        #[test]
        fn hung_child_is_killed_after_timeout() {
            let ping = std::path::Path::new(r"C:\Windows\System32\ping.exe");
            let error = run_enum_process(
                ping,
                &[OsStr::new("-n"), OsStr::new("30"), OsStr::new("127.0.0.1")],
                Duration::from_millis(150),
            )
            .expect_err("timeout must fail loudly");
            let MidiInputError::HostUnavailable(message) = error else {
                panic!("unexpected error variant: {error:?}");
            };
            assert!(message.contains("超时"), "{message}");
        }
    }
}

#[cfg(test)]
mod midi_clock_tests {
    use super::*;

    #[test]
    fn tracks_120_bpm_clock_and_transport() {
        let mut tracker = MidiClockTracker::new();
        let start = MidiEvent {
            timestamp_us: 0,
            status: 0xFA,
            data1: 0,
            data2: 0,
        };
        assert_eq!(tracker.observe(start), Some(MidiClockMessage::Start));

        // 120 BPM => 0.5 s/beat => 20_833.33 us per 24-PPQN pulse
        for i in 0..24_u64 {
            let ev = MidiEvent {
                timestamp_us: i * 20_833,
                status: 0xF8,
                data1: 0,
                data2: 0,
            };
            assert_eq!(tracker.observe(ev), Some(MidiClockMessage::TimingClock));
        }
        let bpm = tracker.bpm().expect("bpm should be estimated");
        assert!((bpm - 120.0).abs() < 0.2, "expected ~120 BPM, got {bpm}");

        let stop = MidiEvent {
            timestamp_us: 600_000,
            status: 0xFC,
            data1: 0,
            data2: 0,
        };
        assert_eq!(tracker.observe(stop), Some(MidiClockMessage::Stop));
    }
}
