//! `midir` 真实接线：端口枚举 → 定长事件 → 预分配无锁环 → 960 PPQ Tick [`ADR-0006`]。
//!
//! # 本模块的语义来源
//!
//! ⭐ **环的语义照抄 `yeban-engine` 的 `ring.rs::event_channel`／`record_channel`**
//! （[`ARCH-RT-001`]）：
//!
//! 1. ⭐ **整事件原子** —— 推送失败时**不留下半条事件**（⭐ `rtrb` 的 `push` 对单个元素
//!    是原子的 ⇒ 本模块**只**按"一个 `MidiEvent`"为单位推送），⭐ 且该次失败
//!    **不计入**读者可见的事件流；
//! 2. ⭐ **环满 ⇒ 按事件计数丢弃 ＋ ⛔ 永不阻塞** —— 失败次数记在
//!    [`MidiEventSender::dropped_events`] 上，⭐ 推送路径**立刻返回**；
//! 3. ⭐ **推送路径零分配／零锁** —— 环在**构造期**一次性分配（`rtrb::RingBuffer::new`），
//!    推送/弹出**只碰索引与 `MaybeUninit` 槽位**。
//!
//! ⚠ ⭐ **本模块刻意不依赖 `yeban-engine`**：那会把 `cpal`／声卡后端拖进本 crate，
//! 也会触犯依赖方向守卫 ⇒ ⭐ **复用语义、⛔ 不复用 crate**。
//!
//! ⚠ ⭐ **已登记的断点（`lib.rs` 的四条清单在本模块的落点）**：
//!
//! 1. ⭐ 事件时间戳**取自 `midir` 回调的第一个参数**（⛔ `avoid_timestamping` 保持关闭）；
//! 2. ⭐ 回调内**零分配／零 I/O／不加锁**（⭐ 用本模块的零分配窗口判据判）；
//! 3. ⭐ 换算基准 ＝ **调用方显式给出的 `origin_us`**（⭐ 记在 [`MidiInputSession::origin_us`]），
//!    ⛔ 不是回调到达时刻；
//! 4. ⭐ **`RSK-22` 的抖动量化口径尚未裁定** ⇒ 本模块只给**临时**读数口径
//!    （[`JitterReading`]：p50／p99／max ＋ 样本量），⭐ **标注 `待裁`**，⛔ 不声称 5 Tick 达标。
//!
//! [`ADR-0006`]: ../../docs/adr/ADR-0006-hardware-midi-input-via-midir.md
//! [`ARCH-RT-001`]: ../../docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md

use crate::ticks_from_origin_us;
use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// ⭐ 环的默认容量（⭐ 事件条数，⭐ 与 `ring.rs::DEFAULT_EVENT_CAPACITY` 同量级）。
pub const DEFAULT_EVENT_CAPACITY: usize = 1024;

/// ⭐ 一个 MIDI 输入端口（⭐ **非实时路径** ⇒ 允许分配，[`ADR-0006`] D3）。
///
/// [`ADR-0006`]: ../../docs/adr/ADR-0006-hardware-midi-input-via-midir.md
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiPortInfo {
    /// `midir` 端口列表里的下标（⭐ 连接时用它定位端口）。
    pub index: usize,
    /// 端口名（⭐ 由 `midir` 给出，⭐ 已尽力转成 `String`）。
    pub name: String,
}

/// ⭐ **定长**的 MIDI 事件（⭐ `Copy` ⇒ 环里没有所有权、⭐ 无 `Drop`）。
///
/// ⚠ ⭐ **通道口径（登记项）**：`status`／`data1`／`data2` 是**逐字节**的定长三字节。
/// ⭐ **系统实时（`0xF8 | 0xFA..=0xFC | 0xFE | 0xFF`）** 单字节消息按"`data1 = data2 = 0`"承载；
/// ⚠ ⭐ **系统专用（`0xF0`）、未定义实时（`0xF9`/`0xFD`）与其它多字节/可变长消息不进本结构** ——
/// ⭐ 由 [`MidiEventSender::unsupported_messages`] **计数登记**，⛔ **不静默丢弃**。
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
    ///
    /// 返回 `None` ⇒ ⭐ **本模块不承载**这种消息（⭐ 由调用方计数登记）。
    #[must_use]
    pub const fn data_bytes_expected(status: u8) -> Option<usize> {
        match status {
            // 通道声音消息：⭐ 0x8n/0x9n/0xAn/0xBn/0xEn 两个数据字节。
            0x80..=0xBF | 0xE0..=0xEF => Some(2),
            // 通道消息：⭐ 0xCn/0xDn 一个数据字节。
            0xC0..=0xDF => Some(1),
            // 系统实时：MIDI 1.0 已定义的单字节实时消息（0xF9 / 0xFD 为未定义保留，不承载）。
            0xF8 | 0xFA..=0xFC | 0xFE | 0xFF => Some(0),
            // ⭐ 系统专用（0xF0/0xF7）、系统共同（0xF1..=0xF6）与未定义实时（0xF9/0xFD）⇒ **不承载**。
            _ => None,
        }
    }

    /// ⭐ 由一条**字节消息**组装定长事件（⭐ 纯函数、⭐ **零分配**）。
    ///
    /// ⭐ `None` ⇒ **不承载**（⭐ 长度与状态字节不符、状态字节本就不承载或数据字节最高位为 1）。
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
    ///
    /// ⚠ `bpm` 是**工程当前速度**（审计 #17：此前写死 60 BPM，非 60 BPM 工程
    /// 落点整体缩放出错）；带变速映射的落点走 `yeban_model::time_math` 的
    /// 分段换算，本方法只做恒定速度读数。
    ///
    /// [`MODEL-AST-001`]: ../../docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md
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
    ///
    /// [`ARCH-RT-001`]: ../../docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md
    pub fn push(&mut self, event: MidiEvent) -> bool {
        match self.producer.push(event) {
            Ok(()) => true,
            Err(_full) => {
                // ⭐ 环满：⭐ 事件**整体**没进去 ⇒ ⭐ 按**事件**计数丢弃，⭐ ⛔ 不阻塞、⛔ 不分配。
                self.dropped_events = self.dropped_events.saturating_add(1);
                // ⭐ 同一个事实**再过一次桥**到接收侧（⭐ `Relaxed` 足够 —— 只求最终计数）。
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
        // ⭐ 同一个事实**再过一次桥**：⭐ 接收侧只能读这个原子
        // （⭐ `Relaxed` 足够 —— 只求最终计数，⛔ 不拿它排序任何别的写入）。
        let _ = self.unsupported_shared.fetch_add(1, Ordering::Relaxed);
    }

    fn handle_realtime_byte(&mut self, timestamp_us: u64, byte: u8) {
        // 系统实时字节（含穿插进通道消息里的情形）不得清除 Running Status。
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
    /// **走同一段代码**（⭐ 本函数就是回调体的内核，⭐ 真回调只多一层 `timestamp_us` 绑定）。
    ///
    /// 支持单条消息、多消息合包与 MIDI Running Status（跨消息/包内零分配续传）；
    /// 系统实时字节按 MIDI 规范保持 `running_status` 不变。
    ///
    /// ⭐ **本函数必须保持零分配／零 I/O／零锁**（[`ARCH-RT-001`]）。
    ///
    /// [`ARCH-RT-001`]: ../../docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md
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
                    // SysEx 正常结束：起始时已经计过一次不承载，这里不再计。
                    self.in_sysex = false;
                    idx += 1;
                    continue;
                }
                if byte < 0x80 {
                    // SysEx 数据字节：吞掉，⛔ 不计不承载（整条已按一条计）。
                    idx += 1;
                    continue;
                }
                // 新状态字节（0x80..=0xF6）⇒ 按 MIDI 规范 resync：退出 SysEx，
                // 记一次 resync，然后**不前进下标**，让这个字节按正常消息重新处理。
                self.in_sysex = false;
                self.sysex_resyncs = self.sysex_resyncs.saturating_add(1);
                continue;
            }
            if byte == 0xF0 {
                // SysEx 起始：清 Running Status，整条（可能跨回调）只计一次不承载。
                self.running_status = None;
                self.in_sysex = true;
                self.record_unsupported();
                idx += 1;
                continue;
            }
            if byte >= 0xF0 {
                // 系统共同消息：清除 Running Status 并按固定数据长度跳过。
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
                // 孤立数据字节且当前无有效 Running Status：消费整段孤立数据记一次不承载。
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
    ///
    /// ⚠ ⭐ 口径与 [`MidiEventSender::unsupported_messages`] **同一个事实**：
    /// ⭐ 系统专用/可变长/长度不符的消息**被计数登记**，⛔ 不静默丢弃。
    #[must_use]
    pub fn unsupported_messages(&self) -> u64 {
        self.unsupported_shared.load(Ordering::Relaxed)
    }

    /// ⭐ **被丢弃的事件条数**（⭐ 由发送侧在**环满**时 `fetch_add` 累加 ⇒ ⭐ **控制侧可读**）。
    ///
    /// ⚠ ⭐ 口径与 [`MidiEventSender::dropped_events`] **同一个事实**：⭐ 单位 = **事件条数**
    /// （⛔ 不是字节、⛔ 不是"半条"）；⭐ 环满时事件**整体**没进去 ⇒ ⭐ 这里 +1。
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
    // ⚠ ⭐ `Arc` 的分配发生在**这里**（⭐ 构造期）⇒ ⭐ 回调路径上只剩 `fetch_add` ✓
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
///
/// ⚠ ⭐ 人类裁决：⭐ `RSK-22` 的**量化口径留待实现期再裁** ⇒ ⭐ 本结构只把
/// **p50／p99／max ＋ 样本量** 摆出来，⛔ **不得**据此声称"5 Tick 那条线已达标"。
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
///
/// ⭐ 口径：⭐ 对**排序后的偏差**取 `p50 = 第 ⌈n/2⌉ 个`、`p99 = 第 ⌈0.99n⌉ 个`、
/// `max = 最后一个`；⭐ `n == 0` ⇒ 全 0（⭐ ⛔ 不 panic）。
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

/// ⭐ **枚举输入端口**（⭐ 非实时路径 ⇒ 允许分配）。
///
/// ⚠ ⭐ **零端口（⭐ 无声卡／无 MIDI 设备）⇒ 返回空 `Vec`、⭐ ⛔ 不 panic、⛔ 不阻塞**
/// （⭐ 照输出侧 `enumerate_output_devices` 的惯例）。
///
/// # Errors
///
/// ⭐ 只在 `midir` 宿主**自身**不可用时返回 [`MidiInputError::HostUnavailable`]。
#[cfg(feature = "midi-input")]
pub fn enumerate_input_ports() -> Result<Vec<MidiPortInfo>, MidiInputError> {
    let mut host = midir::MidiInput::new("yeban-midi-io")
        .map_err(|error| MidiInputError::HostUnavailable(error.to_string()))?;
    host.ignore(midir::Ignore::None);
    // ⭐ 零端口 ⇒ 空 Vec（⛔ 不报错、⛔ 不 panic）。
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

/// ⭐ 一次**已连接**的输入会话（⭐ 持有 `midir` 的连接 ⇒ 掉线即关闭端口）。
///
/// ⚠ ⭐ **生命周期断点**：⭐ `midir` 的 `connect → 真回调线程` 在**本机与 CI 都无法覆盖**
/// （⭐ CI 容器无 MIDI 硬件）⇒ ⭐ 本结构只在**有声卡的机器**上才会真正跑到回调。
#[cfg(feature = "midi-input")]
pub struct MidiInputSession {
    origin_us: u64,
    /// ⭐ T-FIX-1016：建连时的端口名（⭐ 稳定身份；重连/探测都按它匹配）。
    port_name: String,
    /// ⭐ T-FIX-1016：建连时的端口下标（⭐ 只作读数，⛔ 不用于重连）。
    port_index: usize,
    /// ⭐ T-FIX-1016：建连时的事件环容量（⭐ 重连时原样复用）。
    capacity: usize,
    // ⭐ **RAII 句柄**：⭐ 只为"⭐ 会话活着 ⇒ 端口保持打开"而持有
    // （⭐ `midir` 在连接被 drop 时关闭端口）⇒ ⭐ **刻意不读**它。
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
    ///
    /// ⛔ 不在 midir 回调内调用：本函数会重新枚举端口（I/O + 分配）。
    #[must_use]
    pub fn presence(&self) -> PortPresence {
        let ports = enumerate_input_ports().unwrap_or_default();
        probe_port(&ports, &self.port_name)
    }

    /// ⭐ T-FIX-1016：按**端口名**重连（⭐ 控制侧调用）。
    ///
    /// 重新枚举并按名匹配：找不到 ⇒ PortNotFound；同名多端口 ⇒ AmbiguousPort
    /// （⛔ 不猜）；成功 ⇒ 用新连接替换旧连接与事件环。
    ///
    /// # Errors
    ///
    /// 见 MidiInputError：HostUnavailable / PortNotFound / AmbiguousPort / ConnectFailed。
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
    ///
    /// ⚠ ⭐ 与 [`MidiEventSender::unsupported_messages`] **同一个事实**：⭐ 回调内核里
    /// 一次 `fetch_add` ⇒ ⭐ 控制侧（⭐ app／MCP）都能读到它。
    #[must_use]
    pub fn unsupported_messages(&self) -> u64 {
        self.receiver.unsupported_messages()
    }

    /// ⭐ **被丢弃的事件条数**（⭐ 转发到接收侧的共享计数；⭐ 与
    /// [`MidiEventSender::dropped_events`] **同一个事实**）。
    #[must_use]
    pub fn dropped_events(&self) -> u64 {
        self.receiver.dropped_events()
    }
}

/// ⭐ **连接一个输入端口**（⭐ feature `midi-input` 之下）。
///
/// ⚠ ⭐ **`origin_us` 必须由调用方显式给出**（[`ADR-0006`] D4）：⭐ 典型做法是
/// **连接时取一次 `midir` 时间戳**（⭐ 例：⭐ 在控制侧的第一次 `Instant` 采样对应的
/// `midir` 时间戳）作为会话起点，⭐ 并把它记进 [`MidiInputSession::origin_us`]。
/// ⛔ **本函数不接受"当前时刻"当基准** —— 那会把线程调度延迟算进音乐时间
/// （⭐ 那正是 `RSK-22` 要量的抖动）。
///
/// # Errors
///
/// ⭐ 宿主不可用 ⇒ [`MidiInputError::HostUnavailable`]；
/// ⭐ 端口下标越界 ⇒ [`MidiInputError::NoSuchPort`]；
/// ⭐ `connect` 失败 ⇒ [`MidiInputError::ConnectFailed`]。
///
/// [`ADR-0006`]: ../../docs/adr/ADR-0006-hardware-midi-input-via-midir.md
#[cfg(feature = "midi-input")]
pub fn open_input(
    index: usize,
    origin_us: u64,
    capacity: usize,
) -> Result<MidiInputSession, MidiInputError> {
    // ⚠ T-FIX-1016：下标是**枚举那一刻**的快照，热插拔后会漂移（旧下标可能连到
    // 另一台设备）。新代码请用 open_input_by_name；本入口保留给既有调用方，
    // 并在建连时把端口名一并记进会话（重连按名字，不按下标）。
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
///
/// 建连时重新枚举并**按名字精确匹配**：
/// ⭐ 一个都没有 ⇒ MidiInputError::PortNotFound；
/// ⭐ 同名多于一个 ⇒ MidiInputError::AmbiguousPort（⛔ 不猜）。
///
/// # Errors
///
/// 宿主不可用 ⇒ HostUnavailable；端口缺失 / 重名 ⇒ PortNotFound / AmbiguousPort；
/// connect 失败 ⇒ ConnectFailed。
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
    // ⭐ 回调体与 `MidiEventSender::handle_message`（判据里判的那个）**是同一段代码**
    // ⇒ ⭐ 本机判据覆盖的就是真回调执行的那条路径（⭐ 只多一层 `midir` 的 `timestamp_us` 绑定）。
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
///
/// # Errors
///
/// 0 个 ⇒ PortNotFound；多于 1 个 ⇒ AmbiguousPort（⛔ 不猜第一个）。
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 判据 ①：⭐ 环是**整事件原子**的 —— ⭐ 放进去 N 条、弹出来必须**逐条完整**
    /// （⭐ 字段全等），⭐ ⛔ 不会出现"半条"。
    #[test]
    fn events_come_out_whole_and_exactly_as_pushed() {
        let (mut sender, mut receiver) = event_channel(8);
        let pushed = [
            MidiEvent {
                timestamp_us: 10,
                status: 0x90,
                data1: 60,
                data2: 100,
            },
            MidiEvent {
                timestamp_us: 20,
                status: 0x80,
                data1: 60,
                data2: 0,
            },
            MidiEvent {
                timestamp_us: 30,
                status: 0xB0,
                data1: 7,
                data2: 127,
            },
        ];
        for event in pushed {
            assert!(sender.push(event), "环未满 ⇒ 必须接收");
        }
        assert_eq!(sender.dropped_events(), 0);
        let mut popped = Vec::new();
        while let Some(event) = receiver.pop() {
            popped.push(event);
        }
        assert_eq!(popped, pushed, "逐条必须与推入的完全相同");
    }

    /// 判据 ②：⭐ **环满 ⇒ 按事件计数丢弃 ＋ 立刻返回**（⭐ ⛔ 不阻塞、⭐ ⛔ 不留半条）。
    #[test]
    fn a_full_ring_drops_whole_events_and_never_blocks() {
        let (mut sender, mut receiver) = event_channel(2);
        let event = MidiEvent {
            timestamp_us: 1,
            status: 0x90,
            data1: 1,
            data2: 2,
        };
        assert!(sender.push(event));
        assert!(sender.push(event));
        // ⭐ 这两次必然失败：⭐ 容量是 2。
        assert!(!sender.push(event));
        assert!(!sender.push(event));
        assert_eq!(sender.dropped_events(), 2, "丢弃必须**按事件**计数");
        // ⭐ 读者侧**仍然只看到 2 条完整事件**（⛔ 没有半条、⛔ 没有空洞）。
        assert_eq!(receiver.pending(), 2);
        let first = receiver.pop().expect("完整事件");
        let second = receiver.pop().expect("完整事件");
        assert_eq!(first, event);
        assert_eq!(second, event);
        assert!(receiver.pop().is_none(), "读完即空");
    }

    /// 判据 ③：⭐ **模拟回调体**：⭐ 由字节消息组装定长事件并推进环（⭐ 与真回调同段代码）。
    #[test]
    fn the_simulated_callback_body_pushes_expected_events() {
        let (mut sender, mut receiver) = event_channel(8);
        sender.handle_message(1_000, &[0x90, 60, 100]); // ⭐ NoteOn 三字节
        sender.handle_message(2_000, &[0xC0, 5]); // ⭐ ProgramChange 两字节
        sender.handle_message(3_000, &[0xF8]); // ⭐ 系统实时 一字节
        assert_eq!(receiver.pending(), 3);
        assert_eq!(
            receiver.pop(),
            Some(MidiEvent {
                timestamp_us: 1_000,
                status: 0x90,
                data1: 60,
                data2: 100
            })
        );
        assert_eq!(
            receiver.pop(),
            Some(MidiEvent {
                timestamp_us: 2_000,
                status: 0xC0,
                data1: 5,
                data2: 0
            }),
            "一个数据字节的消息 ⇒ data2 补 0"
        );
        assert_eq!(
            receiver.pop(),
            Some(MidiEvent {
                timestamp_us: 3_000,
                status: 0xF8,
                data1: 0,
                data2: 0
            }),
            "系统实时 ⇒ 没有数据字节"
        );
    }

    /// 判据 ④（⭐ **登记项**）：⭐ **不承载**的消息被**计数登记**，⭐ ⛔ 不静默丢弃。
    #[test]
    fn unsupported_messages_are_counted_not_silently_dropped() {
        let (mut sender, _receiver) = event_channel(8);
        // ⭐ 系统专用（0xF0）：本模块不承载。
        sender.handle_message(1, &[0xF0, 0x7E, 0x00, 0xF7]);
        // ⭐ 系统共同（0xF1）：本模块不承载。
        sender.handle_message(2, &[0xF1, 0x00]);
        // ⭐ 长度与状态字节不符：也不承载。
        sender.handle_message(3, &[0x90, 60]);
        assert_eq!(sender.unsupported_messages(), 3, "不承载的消息必须被计数");
        assert_eq!(sender.dropped_events(), 0, "它们不是环满丢弃");
    }

    /// 判据 ⑤：⭐ 模拟事件序列 ⇒ Tick **单调不减**，⭐ 且**真的在推进**（⭐ 反向对照）。
    #[test]
    fn simulated_timestamps_map_to_monotonic_ticks() {
        let origin = 1_000_000;
        let (mut sender, mut receiver) = event_channel(64);
        for step in 0..16u64 {
            // ⭐ 每 1/16 拍（62.5 ms）一条，⭐ 全部用 `midir` 的原始时间戳（⭐ 不用 Instant）。
            sender.handle_message(origin + step * 62_500, &[0x90, 60, 100]);
        }
        let ticks: Vec<u64> = core::iter::from_fn(|| receiver.pop())
            .map(|event| event.ticks_from(origin, 60.0))
            .collect();
        assert_eq!(ticks.len(), 16, "16 条都必须能被读到");
        assert!(
            ticks.windows(2).all(|pair| pair[0] <= pair[1]),
            "Tick 必须单调不减：{ticks:?}"
        );
        assert!(ticks[15] > 0, "序列必须真的推进：{ticks:?}");
        assert_eq!(ticks[15], 900, "15 × 60 Tick（每 62.5 ms = 1/16 拍）");
    }

    /// 判据 ⑥：⭐ `MidiEvent` 是 **`Copy` 的定长结构**（⭐ 环里没有所有权／没有 `Drop`）。
    #[test]
    fn the_event_is_copy_and_fixed_size() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<MidiEvent>();
        assert_eq!(
            core::mem::size_of::<MidiEvent>(),
            8 + 1 + 1 + 1 + 5, // ⭐ u64 + 三个 u8 + 对齐填充
            "定长事件的大小必须被钉住（⭐ 改动即红）"
        );
    }

    /// 判据 ⑦（⭐ **R253① 的形态**）：⭐ 状态字节 ⇒ 期望数据字节数 的**双向**表 ——
    /// ⭐ 每个承载的族恰好一条，⭐ ⛔ 不许有"漏族的通配"。
    #[test]
    fn the_status_byte_table_is_two_way_complete() {
        let mut expected: Vec<(u8, Option<usize>)> = Vec::new();
        for status in 0x80u8..=0xFF {
            expected.push((status, MidiEvent::data_bytes_expected(status)));
        }
        assert_eq!(expected.len(), 128, "全部 128 个状态字节都要表态");
        let two = expected
            .iter()
            .filter(|(_, n)| *n == Some(2))
            .map(|(s, _)| *s)
            .collect::<Vec<_>>();
        let one = expected
            .iter()
            .filter(|(_, n)| *n == Some(1))
            .map(|(s, _)| *s)
            .collect::<Vec<_>>();
        let zero = expected
            .iter()
            .filter(|(_, n)| *n == Some(0))
            .map(|(s, _)| *s)
            .collect::<Vec<_>>();
        let none = expected
            .iter()
            .filter(|(_, n)| n.is_none())
            .map(|(s, _)| *s)
            .collect::<Vec<_>>();
        assert_eq!(two.len() + one.len() + zero.len() + none.len(), 128);
        // ⭐ 逐族推导：
        // ⭐ 两个数据字节的族是 `0x80..=0xBF`（**64** 个）＋ `0xE0..=0xEF`（**16** 个）= **80**；
        // ⭐ 一个数据字节的族是 `0xC0..=0xDF`（**32** 个）；
        // ⭐ 已定义系统实时字节为 `0xF8 | 0xFA..=0xFC | 0xFE | 0xFF`（**6** 个）；
        // ⭐ 不承载的是 `0xF0..=0xF7`（**8** 个）＋ 未定义保留实时 `0xF9` / `0xFD`（**2** 个）= **10** 个；
        // ⭐ 80 + 32 + 6 + 10 = 128。
        assert_eq!(
            (two.len(), one.len(), zero.len(), none.len()),
            (80, 32, 6, 10),
            "两字节族 0x80..=0xBF(64) + 0xE0..=0xEF(16) = 80；一字节 0xC0..=0xDF = 32；\
             已定义实时 = 6；不承载(0xF0..=0xF7 + 0xF9/0xFD) = 10"
        );
    }

    /// 判据 ⑧（⭐ `RSK-22` **临时**口径）：⭐ p50／p99／max ＋ 样本量，⭐ 且**空集不 panic**。
    ///
    /// ⚠ ⭐ 本判据**只钉读数口径**，⛔ **不**声称"5 Tick 那条线已达标"（⭐ 待裁）。
    #[test]
    fn the_provisional_jitter_reading_is_defined_and_does_not_panic_on_empty() {
        assert_eq!(
            jitter_reading(&[]),
            JitterReading {
                n: 0,
                p50: 0,
                p99: 0,
                max: 0
            }
        );
        // ⭐ 100 个样本：⭐ 偏差 = 0..99 Tick。
        let samples: Vec<u64> = (0..100).collect();
        let reading = jitter_reading(&samples);
        assert_eq!(reading.n, 100);
        assert_eq!(reading.p50, 49, "第 ⌈100/2⌉ = 50 个 ⇒ 下标 49");
        assert_eq!(reading.p99, 98, "第 ⌈99⌉ = 99 个 ⇒ 下标 98");
        assert_eq!(reading.max, 99);
        // ⭐ 口径是**序统计量**⇒ 与输入顺序无关（⭐ 反向对照）。
        let mut shuffled = samples.clone();
        shuffled.reverse();
        assert_eq!(jitter_reading(&shuffled), reading);
    }

    /// 判据 ⑨：⭐ **端口枚举的零端口路径**：⭐ 调用必须返回 `Result`、⭐ ⛔ 不 panic。
    ///
    /// ⚠ ⭐ **不断言个数**（⭐ 本机可能**有** MIDI 设备也可能没有 ⇒ 个数不是判据）。
    #[cfg(feature = "midi-input")]
    #[test]
    fn port_enumeration_returns_a_result_and_never_panics() {
        match enumerate_input_ports() {
            Ok(ports) => {
                for port in &ports {
                    assert!(!port.name.is_empty(), "端口名尽力转换 ⇒ 非空；{port:?}");
                }
                eprintln!(
                    "DIAGNOSTIC enumerate_input_ports: 本机端口数={} (⛔ 不是判据)",
                    ports.len()
                );
            }
            Err(error) => {
                // ⭐ 宿主不可用也是**合法**结果（⭐ ⛔ 不 panic）。
                eprintln!("DIAGNOSTIC enumerate_input_ports: 宿主不可用={error}");
            }
        }
    }

    /// 判据 ⑩（⭐ **`RSK-22` 临时读数**）：⭐ 用**模拟**事件序列量"⭐ 相对名义网格的 Tick 偏差"，
    /// ⭐ 只**打印**读数（p50／p99／max ＋ 样本量 N），⭐ **不作为达标断据**。
    ///
    /// ⚠ ⭐ 人类裁决：⭐ `RSK-22` 的口径**留待实现期再裁** ⇒ ⭐ 本判据**只钉口径与可读性**，
    /// ⛔ **不**声称"⭐ 抖动 > 5 Ticks 不可接受"那条线已达标（⭐ 也 ⛔ 不声称未达标）。
    #[test]
    fn a_provisional_jitter_reading_is_printed_for_rsk22() {
        let origin = 1_000_000_u64;
        // ⭐ 名义网格：⭐ 每 62.5 ms（1/16 拍 = 60 Tick）一条 ⇒ 1000 条事件。
        let nominal_step_us = 62_500_u64;
        let mut state = 0x1234_5678_u64;
        let (mut sender, mut receiver) = event_channel(4096);
        for step in 0..1000_u64 {
            // ⭐ 线性同余（⛔ 不引 `rand` 依赖）：⭐ 抖动落 0..=4 ms（⭐ 即 0..≈4 Tick）。
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let jitter_us = (state >> 33) % 4_001;
            sender.handle_message(
                origin + step * nominal_step_us + jitter_us,
                &[0x90, 60, 100],
            );
        }
        let deviations: Vec<u64> = core::iter::from_fn(|| receiver.pop())
            .enumerate()
            .map(|(step, event)| {
                let nominal = origin + step as u64 * nominal_step_us;
                // ⭐ 偏差用**同一个**换算函数 ⇒ 口径一致（⭐ 单位 = Tick）。
                // ⚠ 速度取本判据自己的名义网格（62.5 ms = 60 Tick ⇔ 60 BPM）：
                // 这是 RSK-22 临时诊断的**单位约定**，不是工程落点换算。
                ticks_from_origin_us(origin + event.timestamp_us.abs_diff(nominal), origin, 60.0)
            })
            .collect();
        let reading = jitter_reading(&deviations);
        eprintln!(
            "DIAGNOSTIC RSK-22（临时口径，★待裁★）: n={} p50={} p99={} max={} 单位=Tick；\
             负载=cargo test 单进程本机、无并发重活",
            reading.n, reading.p50, reading.p99, reading.max
        );
        assert_eq!(reading.n, 1000, "样本量必须是 1000（⭐ 读数才有分母）");
        assert!(
            reading.p50 <= reading.p99 && reading.p99 <= reading.max,
            "序统计量必须有序：{reading:?}"
        );
    }

    /// 判据 ⑪（⭐ **`jitter_reading` 的三条结构性质**）：⭐ 判据 ⑧／⑩ 已在**它们的**输入上
    /// 断言过序关系（⭐ 也断言了空集不 panic）⇒ ⭐ 本条补的是**别处没有的两条**，⭐ 并把序关系
    /// 扩到**形状各异**的输入：
    ///
    /// 1. ⭐ **序关系（⭐ 扩展）**：⭐ `p50 ≤ p99 ≤ max`，⭐ 对**空集／单点／全等／含 `u64::MAX`／逆序**都成立；
    /// 2. ⭐ ⭐ **不发明数字**：⭐ 报出的 `p50`／`p99`／`max` **每一个都必须是输入里的某个样本**
    ///    （⭐ 反伪造：⭐ 若将来有人改成插值、取上界或四舍五入 ⛔ 本判据会红）；
    /// 3. ⭐ ⭐ **逐点占优 ⇒ 单调**：⭐ 若 `b[i] ≥ a[i]` 对每个 `i` 成立，⭐ 则三个统计量
    ///    ⛔ **都不得变小**（⭐ 序统计量必须忠实于"⭐ 偏差整体变大"这件事）。
    #[test]
    fn the_jitter_reading_is_ordered_and_never_invents_numbers() {
        // ⭐ 形状各异的输入（⭐ 含空集与极值 ⇒ ⭐ 覆盖 `rank.min(n)` 与 `div_ceil` 的边界）。
        let shapes: [&[u64]; 6] = [
            &[],
            &[7],
            &[5, 9],
            &[4, 4, 4, 4, 4],
            &[0, u64::MAX],
            &[9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
        ];
        for shape in shapes {
            let reading = jitter_reading(shape);
            assert_eq!(reading.n, shape.len(), "n 必须等于样本数：{shape:?}");
            assert!(
                reading.p50 <= reading.p99 && reading.p99 <= reading.max,
                "序关系对任意形状都必须成立：{shape:?} ⇒ {reading:?}"
            );
            if shape.is_empty() {
                assert_eq!(
                    (reading.p50, reading.p99, reading.max),
                    (0, 0, 0),
                    "空集 ⇒ 三个统计量都是 0（⛔ 不 panic）"
                );
                continue;
            }
            for (name, value) in [
                ("p50", reading.p50),
                ("p99", reading.p99),
                ("max", reading.max),
            ] {
                assert!(
                    shape.contains(&value),
                    "报出的 {name} = {value} 必须是输入里的某个样本（⛔ 不发明数字）：{shape:?}"
                );
            }
        }

        // ⭐ 逐点占优 ⇒ 单调：⭐ 给每个样本加一个**非负**增量（⭐ 含饱和边界），⭐ 三个统计量 ⛔ 不得变小。
        let base: Vec<u64> = (0_u64..97).map(|i| (i * 37) % 101).collect();
        for bump in [0_u64, 1, 3, 250, u64::MAX / 2] {
            let raised: Vec<u64> = base.iter().map(|v| v.saturating_add(bump)).collect();
            let (before, after) = (jitter_reading(&base), jitter_reading(&raised));
            assert!(
                after.p50 >= before.p50,
                "p50 ⛔ 不得随逐点增量变小：{before:?} ⇒ {after:?}"
            );
            assert!(
                after.p99 >= before.p99,
                "p99 ⛔ 不得随逐点增量变小：{before:?} ⇒ {after:?}"
            );
            assert!(
                after.max >= before.max,
                "max ⛔ 不得随逐点增量变小：{before:?} ⇒ {after:?}"
            );
        }
    }

    /// 判据 ⑪（⭐ **计数过桥**）：⭐ 送 **N** 条**不承载**的消息 ⇒ ⭐ **接收侧读到的计数必须 = N**；
    /// ⭐ 之后再送几条**可承载**的 ⇒ ⭐ 计数**不变**（⭐ 反向对照：⭐ 计数器不是"来了就加"）。
    #[test]
    fn the_unsupported_count_crosses_to_the_receiver() {
        let (mut sender, receiver) = event_channel(64);
        assert_eq!(receiver.unsupported_messages(), 0, "初始为 0");
        for _ in 0..7 {
            // ⭐ 系统专用（0xF0）⇒ 本模块不承载。
            sender.handle_message(1, &[0xF0, 0x7E, 0x00, 0xF7]);
        }
        assert_eq!(
            receiver.unsupported_messages(),
            7,
            "⭐ 计数必须过桥到接收侧"
        );
        assert_eq!(sender.unsupported_messages(), 7, "⭐ 两侧读数必须一致");
        // ⭐ 反向对照：⭐ 可承载的消息**不得**抬高这个计数。
        for step in 0..5 {
            sender.handle_message(step, &[0x90, 60, 100]);
        }
        assert_eq!(
            receiver.unsupported_messages(),
            7,
            "⭐ 可承载的消息⛔ 不许抬高不承载计数"
        );
        // ⭐ 再补一条不承载的 ⇒ 两侧同步 +1。
        sender.handle_message(2, &[0xF1, 0x00]);
        assert_eq!(receiver.unsupported_messages(), 8);
        assert_eq!(sender.unsupported_messages(), 8);
    }

    /// 判据 ⑫（⭐ **丢弃计数过桥 ＋ 反向对照成对**）：
    /// ⭐ ① 用小容量环**灌满**它 ⇒ ⭐ **接收侧读到的丢弃数 = 发送侧读到的，且 > 0**；
    /// ⭐ ② **反向对照**：⭐ 环**不溢**时 ⇒ ⭐ 读数 = **0**（⭐ 排除"换一种写死"）。
    #[test]
    fn the_dropped_event_count_crosses_to_the_receiver() {
        // ① 溢出的那一侧。
        let (mut sender, receiver) = event_channel(2);
        let event = MidiEvent {
            timestamp_us: 1,
            status: 0x90,
            data1: 60,
            data2: 100,
        };
        assert_eq!(receiver.dropped_events(), 0, "初始为 0");
        assert!(sender.push(event));
        assert!(sender.push(event));
        for _ in 0..5 {
            assert!(!sender.push(event), "环满 ⇒ 必须返回 false");
        }
        assert_eq!(receiver.dropped_events(), 5, "⭐ 丢弃计数必须过桥到接收侧");
        assert_eq!(sender.dropped_events(), 5, "⭐ 两侧读数必须一致");
        assert!(receiver.dropped_events() > 0);

        // ② 不溢的那一侧（⭐ 反向对照）。
        let (mut calm_sender, calm_receiver) = event_channel(8);
        for _ in 0..3 {
            assert!(calm_sender.push(event));
        }
        assert_eq!(
            calm_receiver.dropped_events(),
            0,
            "⭐ 环不溢 ⇒ 丢弃数必须是 0（⭐ 否则上面那个数可能是写死的）"
        );
        assert_eq!(calm_sender.dropped_events(), 0);
    }

    #[test]
    fn running_status_multi_message_and_interleaved_realtime_work_without_alloc() {
        let (mut sender, mut receiver) = event_channel(16);
        // 包内 Note On 复用 Running Status，中间夹系统实时 Clock 0xF8（不得清 Running Status）。
        sender.handle_message(100, &[0x90, 60, 100, 0xF8, 64, 90]);
        // 下一包只传数据字节也应沿用 Running Status。
        sender.handle_message(200, &[67, 80]);
        // 系统共同消息必须清除 Running Status；随后孤立数据字节计入 unsupported。
        sender.handle_message(300, &[0xF1, 0x00]);
        sender.handle_message(400, &[60, 100]);

        let mut events = Vec::new();
        while let Some(ev) = receiver.pop() {
            events.push(ev);
        }
        assert_eq!(events.len(), 4);
        assert_eq!(
            (events[0].status, events[0].data1, events[0].data2),
            (0x90, 60, 100)
        );
        assert_eq!(events[1].status, 0xF8);
        assert_eq!(
            (events[2].status, events[2].data1, events[2].data2),
            (0x90, 64, 90)
        );
        assert_eq!(
            (events[3].status, events[3].data1, events[3].data2),
            (0x90, 67, 80)
        );
        assert_eq!(receiver.unsupported_messages(), 2);
    }

    #[test]
    fn undefined_realtime_and_high_bit_data_bytes_are_rejected() {
        assert_eq!(MidiEvent::data_bytes_expected(0xF9), None);
        assert_eq!(MidiEvent::data_bytes_expected(0xFD), None);
        assert_eq!(MidiEvent::from_message(0, &[0x90, 0x80, 64]), None);
        assert_eq!(MidiEvent::from_message(0, &[0x90, 60, 0xF0]), None);
        assert_eq!(MidiEvent::from_message(0, &[0xF9]), None);
        assert_eq!(MidiEvent::from_message(0, &[0xFD]), None);

        let ev = MidiEvent {
            timestamp_us: 1_000_000,
            status: 0x90,
            data1: 60,
            data2: 100,
        };
        assert_eq!(ev.ticks_from(0, 120.0), 1920);
    }
}

#[cfg(test)]
mod t_fix_1016_tests {
    use super::*;

    fn channel() -> (MidiEventSender, MidiEventReceiver) {
        event_channel(32)
    }

    #[test]
    fn fragmented_sysex_counts_once_across_callbacks() {
        let (mut sender, mut receiver) = channel();
        sender.handle_message(1, &[0xF0, 0x01, 0x02]);
        sender.handle_message(2, &[0x03, 0x04]);
        sender.handle_message(3, &[0xF7]);
        assert_eq!(sender.unsupported_messages(), 1, "分片 SysEx 只计一条");
        assert_eq!(sender.sysex_resyncs(), 0, "正常结束不产生 resync");
        assert!(receiver.pop().is_none(), "SysEx 不进事件环");
    }

    #[test]
    fn realtime_inside_sysex_is_still_emitted() {
        let (mut sender, mut receiver) = channel();
        sender.handle_message(1, &[0xF0, 0xF8]);
        sender.handle_message(2, &[0x10, 0x11]);
        sender.handle_message(3, &[0xF7]);
        assert_eq!(sender.unsupported_messages(), 1);
        let event = receiver.pop().expect("实时字节必须进环");
        assert_eq!(event.status, 0xF8);
    }

    #[test]
    fn new_status_byte_resyncs_and_keeps_the_message() {
        let (mut sender, mut receiver) = channel();
        sender.handle_message(1, &[0xF0, 0x01, 0x02]);
        sender.handle_message(2, &[0x90, 60, 100]);
        assert_eq!(sender.unsupported_messages(), 1, "SysEx 只计一次");
        assert_eq!(sender.sysex_resyncs(), 1, "新状态字节必须记一次 resync");
        let event = receiver.pop().expect("resync 后的音符必须保留");
        assert_eq!((event.status, event.data1, event.data2), (0x90, 60, 100));
    }

    #[test]
    fn sysex_followed_by_normal_message_in_one_packet() {
        let (mut sender, mut receiver) = channel();
        sender.handle_message(1, &[0xF0, 0x01, 0xF7, 0x90, 64, 90]);
        assert_eq!(sender.unsupported_messages(), 1);
        assert_eq!(sender.sysex_resyncs(), 0);
        let event = receiver.pop().expect("包内后续音符必须保留");
        assert_eq!((event.status, event.data1), (0x90, 64));
    }

    fn port(index: usize, name: &str) -> MidiPortInfo {
        MidiPortInfo {
            index,
            name: name.to_owned(),
        }
    }

    #[test]
    fn locate_port_by_name_reports_missing_and_duplicates() {
        let ports = vec![port(0, "A"), port(1, "B"), port(2, "B")];
        assert_eq!(locate_port_by_name(&ports, "A"), Ok(0));
        assert_eq!(
            locate_port_by_name(&ports, "C"),
            Err(MidiInputError::PortNotFound {
                name: "C".to_owned()
            })
        );
        assert_eq!(
            locate_port_by_name(&ports, "B"),
            Err(MidiInputError::AmbiguousPort {
                name: "B".to_owned(),
                matches: 2
            })
        );
    }

    #[test]
    fn probe_port_reports_presence() {
        let ports = vec![port(0, "A"), port(1, "B"), port(2, "B")];
        assert_eq!(probe_port(&ports, "A"), PortPresence::Present { index: 0 });
        assert_eq!(
            probe_port(&ports, "B"),
            PortPresence::Ambiguous { matches: 2 }
        );
        assert_eq!(probe_port(&ports, "C"), PortPresence::Missing);
    }
}
