//! `midir` 真实接线（输出侧）：端口枚举 → 定长消息 → 发送 → 计数 [`ADR-0006`]。
//!
//! # 本模块的语义来源
//!
//! ⭐ **与输入侧（[`input`]）同口径**：
//!
//! 1. ⭐ **定长三字节** —— 输出消息与 [`input::MidiEvent`] 同形（`status`／
//!    `data1`／`data2`），状态字节 ⇒ 数据字节数的表以输入侧那张为底
//!    （[`input::MidiEvent::data_bytes_expected`]，输入侧单测已钉
//!    80／32／6／10），**再加四条系统共同**（`0xF1`／`0xF2`／`0xF3`／`0xF6`，
//!    走带控制要发）；
//! 2. ⭐ **发送路径零分配** —— 消息在**栈上**组装（`[u8; 3]`），`send` 只做
//!    一次 sink 调用，⭐ **不**在发送路径上分配；
//! 3. ⭐ **响亮报错** —— 非法值（通道 ＞15、数据字节 ≥0x80、SysEx／多条／
//!    未定义实时）**返回 `Err`／`None`**，⭐ ⛔ 不静默钳制、不静默丢弃；
//! 4. ⭐ **无硬件可判** —— 发送字节流的判据走 [`LoopbackSink`]（回环），
//!    与真端口的接线只差一层 [`MidiOutputSink`]；
//! 5. ⭐ **按名建连** —— 热插拔后下标会漂移（输入侧 T-FIX-1016 的教训），
//!    新代码请用 [`open_output_by_name`]；下标入口保留给既有调用方。
//!
//! ⚠ ⭐ **已登记的断点（与输入侧同款）**：⭐ `midir` 的 `MidiOutput::connect → send`
//! 在**本机与 CI 都无法覆盖**（⭐ CI 容器无 MIDI 硬件）⇒ ⭐ 判据覆盖的是
//! **发送路径的内核**（消息组装 ＋ 单条校验 ＋ 计数），⭐ 真端口发送与它
//! **走同一段代码**，⭐ 但"⭐ OS 真的把字节送出去"这一层**只能在有声卡的机器上验**。
//! 真机验证需求见回执（T-FIX-2012328）。
//!
//! [`ADR-0006`]: ../../docs/adr/ADR-0006-hardware-midi-input-via-midir.md

use super::input::MidiEvent;

#[cfg(feature = "midi-output")]
use super::input::{MidiPortInfo, PortPresence, locate_port_by_name, probe_port};

/// ⭐ **定长**的 MIDI 输出消息（⭐ `Copy` ⇒ 发送路径没有所有权、⭐ 无 `Drop`）。
///
/// ⚠ ⭐ 与 [`input::MidiEvent`] 同形：`status`／`data1`／`data2` 是**逐字节**的
/// 定长三字节；系统实时（`0xF8 | 0xFA..=0xFC | 0xFE | 0xFF`）单字节消息按
/// "`data1 = data2 = 0`"承载；⭐ **系统专用（`0xF0`）与其它多字节／可变长消息
/// 不进本结构** —— 由 [`MidiOutputSession::send_raw`] 报
/// [`MidiOutputError::InvalidMessage`]，⛔ **不静默丢弃**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiOutputMessage {
    /// 状态字节（⭐ 含通道号的低 4 位）。
    pub status: u8,
    /// 第一个数据字节（⭐ 无数据字节时为 0）。
    pub data1: u8,
    /// 第二个数据字节（⭐ 无第二个数据字节时为 0）。
    pub data2: u8,
}

impl MidiOutputMessage {
    /// ⭐ 通道消息的公共构造：通道 ＞15 或任一数据字节 ≥0x80 ⇒ `None`
    /// （⭐ 响亮，⛔ 不钳制）。
    fn channel(status_base: u8, channel: u8, data1: u8, data2: u8) -> Option<Self> {
        if channel > 15 || data1 >= 0x80 || data2 >= 0x80 {
            return None;
        }
        Some(Self {
            status: status_base | channel,
            data1,
            data2,
        })
    }

    /// ⭐ 音符开（`0x9n`）：通道 0..=15，音高／力度 ＜0x80。
    #[must_use]
    pub fn note_on(channel: u8, note: u8, velocity: u8) -> Option<Self> {
        Self::channel(0x90, channel, note, velocity)
    }

    /// ⭐ 音符关（`0x8n`）：通道 0..=15，音高／力度 ＜0x80。
    #[must_use]
    pub fn note_off(channel: u8, note: u8, velocity: u8) -> Option<Self> {
        Self::channel(0x80, channel, note, velocity)
    }

    /// ⭐ 控制变化（`0xBn`）：通道 0..=15，控制器号／值 ＜0x80。
    #[must_use]
    pub fn control_change(channel: u8, controller: u8, value: u8) -> Option<Self> {
        Self::channel(0xB0, channel, controller, value)
    }

    /// ⭐ 程序切换（`0xCn`）：通道 0..=15，程序号 ＜0x80。
    #[must_use]
    pub fn program_change(channel: u8, program: u8) -> Option<Self> {
        Self::channel(0xC0, channel, program, 0)
    }

    /// ⭐ 弯音（`0xEn`）：通道 0..=15，14 位值 0..=0x3FFF（低 7 位在 `data1`）。
    #[must_use]
    pub fn pitch_bend(channel: u8, value: u16) -> Option<Self> {
        if channel > 15 || value > 0x3FFF {
            return None;
        }
        Some(Self {
            status: 0xE0 | channel,
            data1: (value & 0x7F) as u8,
            data2: ((value >> 7) & 0x7F) as u8,
        })
    }

    /// ⭐ MIDI Clock 脉冲（`0xF8`，单字节；一拍 = 24 个脉冲）。
    #[must_use]
    pub const fn clock() -> Self {
        Self {
            status: 0xF8,
            data1: 0,
            data2: 0,
        }
    }

    /// ⭐ 开始（`0xFA`，单字节）。
    #[must_use]
    pub const fn start() -> Self {
        Self {
            status: 0xFA,
            data1: 0,
            data2: 0,
        }
    }

    /// ⭐ 继续（`0xFB`，单字节）。
    #[must_use]
    pub const fn continue_() -> Self {
        Self {
            status: 0xFB,
            data1: 0,
            data2: 0,
        }
    }

    /// ⭐ 停止（`0xFC`，单字节）。
    #[must_use]
    pub const fn stop() -> Self {
        Self {
            status: 0xFC,
            data1: 0,
            data2: 0,
        }
    }

    /// ⭐ 歌曲位置指针（`0xF2` + 14 位拍数，0..=0x3FFF）。
    #[must_use]
    pub fn song_position_pointer(beats: u16) -> Option<Self> {
        if beats > 0x3FFF {
            return None;
        }
        Some(Self {
            status: 0xF2,
            data1: (beats & 0x7F) as u8,
            data2: ((beats >> 7) & 0x7F) as u8,
        })
    }

    /// ⭐ 组装成**栈上**字节（⭐ 零分配）：返回 `(长度, [u8; 3])`，
    /// 长度由状态字节决定（1／2／3）。
    #[must_use]
    pub fn to_bytes(&self) -> (usize, [u8; 3]) {
        let len = output_data_bytes_expected(self.status).map_or(0, |n| n + 1);
        (len, [self.status, self.data1, self.data2])
    }
}

/// ⭐ 输出侧的状态字节 ⇒ 数据字节数（⭐ 输入侧那张表**再加系统共同**）。
///
/// ⭐ 输入侧 [`MidiEvent::data_bytes_expected`] 刻意不承载系统共同消息
/// （`0xF1`／`0xF2`／`0xF3`／`0xF6`）；输出侧要发走带控制（歌曲位置指针等），
/// 必须承载它们 ⇒ 本函数 = 输入表 ＋ 四条系统共同（`0xF1` → 1、`0xF2` → 2、
/// `0xF3` → 1、`0xF6` → 0）。⭐ **输入侧那张表本身一字不动**（它的单测已钉
/// 80／32／6／10）。
#[must_use]
pub fn output_data_bytes_expected(status: u8) -> Option<usize> {
    match status {
        0xF1 | 0xF3 => Some(1),
        0xF2 => Some(2),
        0xF6 => Some(0),
        _ => MidiEvent::data_bytes_expected(status),
    }
}

/// ⭐ 输出侧的失败面（⭐ ⛔ 不 panic：⭐ 无声卡／无端口 ⇒ 空 `Vec`，⭐ 见
/// [`enumerate_output_ports`]；非法消息 ⇒ [`MidiOutputError::InvalidMessage`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiOutputError {
    /// ⭐ `midir` 自身初始化失败（⭐ 例：⭐ 宿主不可用）。
    HostUnavailable(String),
    /// ⭐ 端口下标越界（⭐ 例：⭐ 枚举之后设备被拔掉）。
    NoSuchPort {
        /// 请求的下标。
        index: usize,
    },
    /// ⭐ 连接失败（⭐ `midir` 的原因）。
    ConnectFailed(String),
    /// ⭐ 按名建连时找不到该端口（⭐ 热插拔后最常见）。
    PortNotFound {
        /// 请求的端口名。
        name: String,
    },
    /// ⭐ 按名建连时同名端口多于一个（⭐ 无法稳定区分 ⇒ ⛔ 不猜）。
    AmbiguousPort {
        /// 请求的端口名。
        name: String,
        /// 匹配到的端口数。
        matches: usize,
    },
    /// ⭐ 会话探测到端口已消失（⭐ 需要调用方决定是否重连）。
    Disconnected {
        /// 会话持有的端口名。
        name: String,
    },
    /// ⭐ 发送失败（⭐ `midir` 的原因；会话本身仍可继续用）。
    SendFailed(String),
    /// ⭐ 消息本身不合法（⭐ SysEx／多条／长度与状态字节不符／数据字节 ≥0x80
    /// ／未定义实时 ⇒ ⭐ 本模块不承载，响亮报错）。
    InvalidMessage(String),
}

impl core::fmt::Display for MidiOutputError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::HostUnavailable(reason) => write!(f, "MIDI 宿主不可用: {reason}"),
            Self::NoSuchPort { index } => write!(f, "没有下标为 {index} 的 MIDI 输出端口"),
            Self::ConnectFailed(reason) => write!(f, "连接 MIDI 输出端口失败: {reason}"),
            Self::PortNotFound { name } => write!(f, "找不到名为 {name} 的 MIDI 输出端口"),
            Self::AmbiguousPort { name, matches } => {
                write!(
                    f,
                    "名为 {name} 的 MIDI 输出端口有 {matches} 个，无法稳定区分"
                )
            }
            Self::Disconnected { name } => write!(f, "MIDI 输出端口 {name} 已断开"),
            Self::SendFailed(reason) => write!(f, "发送 MIDI 消息失败: {reason}"),
            Self::InvalidMessage(reason) => write!(f, "MIDI 消息不合法: {reason}"),
        }
    }
}

impl std::error::Error for MidiOutputError {}

/// ⭐ **发送端**：一次 `send` 就是一条消息落到端口（或回环记录）。
///
/// ⭐ **产品路径**是 [`MidirOutputSink`]（包 `midir::MidiOutputConnection`）；
/// ⭐ **验证路径**是 [`LoopbackSink`]（只记字节，⭐ 不碰硬件）。
/// 实现者须保证：`send` 在发送路径上**不分配**（回环的 `Vec` 增长只在
/// 验证缝里，不在产品路径上）。
pub trait MidiOutputSink {
    /// ⭐ 发送一条已校验的字节消息。
    ///
    /// # Errors
    ///
    /// 端口已关／宿主拒绝 ⇒ [`MidiOutputError::SendFailed`]。
    fn send(&mut self, bytes: &[u8]) -> Result<(), MidiOutputError>;
}

/// ⭐ **回环**：把发出的字节**原样记下来**，⭐ 不碰硬件。
///
/// ⭐ **无硬件验证缝**：验收"发送字节流正确"就拿它判（`recorded()` 与预期
/// 逐字节比对）。⚠ ⭐ 它内部用 `Vec` —— **会分配**，⭐ 因此只用于
/// 测试／验证，⭐ **不走产品发送路径**（产品路径是 [`MidirOutputSink`]）。
#[derive(Debug, Default)]
pub struct LoopbackSink {
    recorded: Vec<u8>,
    messages: u64,
}

impl LoopbackSink {
    /// ⭐ 新建空回环。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// ⭐ 已记录的全部字节（⭐ 按发送顺序拼接）。
    #[must_use]
    pub fn recorded(&self) -> &[u8] {
        &self.recorded
    }

    /// ⭐ 已发送的消息条数（⭐ 单位 = 消息，⛔ 不是字节）。
    #[must_use]
    pub const fn messages_sent(&self) -> u64 {
        self.messages
    }

    /// ⭐ 已记录的字节数。
    #[must_use]
    pub fn bytes_sent(&self) -> u64 {
        self.recorded.len() as u64
    }

    /// ⭐ 清空记录与计数（⭐ 下一轮验证从零起）。
    pub fn clear(&mut self) {
        self.recorded.clear();
        self.messages = 0;
    }
}

impl MidiOutputSink for LoopbackSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), MidiOutputError> {
        self.recorded.extend_from_slice(bytes);
        self.messages = self.messages.saturating_add(1);
        Ok(())
    }
}

/// ⭐ **真端口发送端**（⭐ feature `midi-output` 之下）：包
/// `midir::MidiOutputConnection`，`send` 直传。
#[cfg(feature = "midi-output")]
pub struct MidirOutputSink {
    connection: midir::MidiOutputConnection,
}

#[cfg(feature = "midi-output")]
impl MidiOutputSink for MidirOutputSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), MidiOutputError> {
        self.connection
            .send(bytes)
            .map_err(|error| MidiOutputError::SendFailed(error.to_string()))
    }
}

/// ⭐ 一次**已连接**的输出会话（⭐ 持有发送端 ⇒ 掉线即关闭端口）。
///
/// ⚠ ⭐ **生命周期断点**：⭐ `midir` 的 `connect → send` 在**本机与 CI 都无法覆盖**
/// （⭐ CI 容器无 MIDI 硬件）⇒ ⭐ 本结构只在**有声卡的机器**上才会真正把字节
/// 送出去；本机判据覆盖的是**同一段发送代码**（消息组装 ＋ 单条校验 ＋ 计数），
/// 只是发送端换成了 [`LoopbackSink`]。
pub struct MidiOutputSession {
    /// ⭐ 建连时的端口名（⭐ 稳定身份；重连／探测都按它匹配）。
    port_name: String,
    /// ⭐ 建连时的端口下标（⭐ 只作读数，⛔ 不用于重连）。
    port_index: usize,
    /// ⭐ 发送端（⭐ 产品上是 `MidirOutputSink`，验证时是 `LoopbackSink`）。
    sink: Box<dyn MidiOutputSink + Send>,
    /// ⭐ 已发送的消息条数（⭐ 单位 = 消息）。
    sent_messages: u64,
    /// ⭐ 已发送的字节数。
    sent_bytes: u64,
    /// ⭐ 发送失败的次数（⭐ 响亮计数，⛔ 不静默丢弃）。
    send_errors: u64,
}

impl MidiOutputSession {
    /// ⭐ 用**给定发送端**建会话（⭐ 测试／验证缝：产品请走 [`open_output`]／
    /// [`open_output_by_name`]，它们接真端口）。
    #[must_use]
    pub fn with_sink(
        port_name: String,
        port_index: usize,
        sink: Box<dyn MidiOutputSink + Send>,
    ) -> Self {
        Self {
            port_name,
            port_index,
            sink,
            sent_messages: 0,
            sent_bytes: 0,
            send_errors: 0,
        }
    }

    /// ⭐ 会话的稳定端口名。
    #[must_use]
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// ⭐ 建连时的下标（⭐ 仅供读数；热插拔后可能已漂移）。
    #[must_use]
    pub const fn port_index(&self) -> usize {
        self.port_index
    }

    /// ⭐ 已发送的消息条数（⭐ 单位 = 消息）。
    #[must_use]
    pub const fn sent_messages(&self) -> u64 {
        self.sent_messages
    }

    /// ⭐ 已发送的字节数。
    #[must_use]
    pub const fn sent_bytes(&self) -> u64 {
        self.sent_bytes
    }

    /// ⭐ 发送失败的次数（⭐ 与 `sent_messages` **同一个口径的两面**：
    /// 失败的那次**不计入**已发送）。
    #[must_use]
    pub const fn send_errors(&self) -> u64 {
        self.send_errors
    }

    /// ⭐ **发送一条消息**（⭐ 栈上组装 ⇒ 零分配；失败 ⇒ 计数 +1 并返回 `Err`）。
    ///
    /// # Errors
    ///
    /// 发送端拒绝 ⇒ [`MidiOutputError::SendFailed`]（失败不计入已发送）。
    pub fn send(&mut self, message: MidiOutputMessage) -> Result<(), MidiOutputError> {
        let (len, bytes) = message.to_bytes();
        self.send_validated(&bytes[..len])
    }

    /// ⭐ **发送一条原始字节消息**（⭐ 先校验、再发送；校验不过 ⇒
    /// [`MidiOutputError::InvalidMessage`]，⭐ 字节**不进**发送端）。
    ///
    /// ⭐ 校验规则（以 [`output_data_bytes_expected`] 为准，输入侧
    /// [`MidiEvent::from_message`] 的同源规则再加系统共同）：非空；状态字节
    /// 必须承载；长度必须恰好等于状态字节期望的数据字节数 +1；数据字节
    /// 必须 ＜0x80。⭐ SysEx（`0xF0`）／多条合包／未定义实时（`0xF9`／`0xFD`）
    /// ⇒ 一律 `InvalidMessage`。
    ///
    /// # Errors
    ///
    /// 消息不合法 ⇒ [`MidiOutputError::InvalidMessage`]；发送端拒绝 ⇒
    /// [`MidiOutputError::SendFailed`]。
    pub fn send_raw(&mut self, bytes: &[u8]) -> Result<(), MidiOutputError> {
        let Some(&status) = bytes.first() else {
            return Err(MidiOutputError::InvalidMessage(
                "空消息：至少需要一个状态字节".to_owned(),
            ));
        };
        let Some(expected) = output_data_bytes_expected(status) else {
            return Err(MidiOutputError::InvalidMessage(format!(
                "状态字节 0x{status:02X} 不承载"
            )));
        };
        if bytes.len() != expected + 1 {
            return Err(MidiOutputError::InvalidMessage(format!(
                "长度 {} 与状态字节 0x{status:02X} 期望的 {} 不符",
                bytes.len(),
                expected + 1
            )));
        }
        if bytes[1..].iter().any(|&byte| byte >= 0x80) {
            return Err(MidiOutputError::InvalidMessage(
                "数据字节最高位必须为 0".to_owned(),
            ));
        }
        self.send_validated(bytes)
    }

    /// ⭐ 发送一条**已校验**的字节消息（⭐ 计数口径的唯一落点）。
    fn send_validated(&mut self, bytes: &[u8]) -> Result<(), MidiOutputError> {
        match self.sink.send(bytes) {
            Ok(()) => {
                self.sent_messages = self.sent_messages.saturating_add(1);
                self.sent_bytes = self.sent_bytes.saturating_add(bytes.len() as u64);
                Ok(())
            }
            Err(error) => {
                self.send_errors = self.send_errors.saturating_add(1);
                Err(error)
            }
        }
    }

    /// ⭐ 探测同名端口当前是否还在（⭐ 控制侧调用，允许分配）。
    ///
    /// ⛔ 不在发送路径内调用：本函数会重新枚举端口（I/O + 分配）。
    #[cfg(feature = "midi-output")]
    #[must_use]
    pub fn presence(&self) -> PortPresence {
        let ports = enumerate_output_ports().unwrap_or_default();
        probe_port(&ports, &self.port_name)
    }

    /// ⭐ 按**端口名**重连（⭐ 控制侧调用）。
    ///
    /// 重新枚举并按名匹配：找不到 ⇒ PortNotFound；同名多端口 ⇒ AmbiguousPort
    /// （⛔ 不猜）；成功 ⇒ 用新会话替换旧会话（计数清零，⭐ 如实重新开始）。
    ///
    /// # Errors
    ///
    /// 见 MidiOutputError：HostUnavailable / PortNotFound / AmbiguousPort / ConnectFailed。
    #[cfg(feature = "midi-output")]
    pub fn reconnect(&mut self) -> Result<(), MidiOutputError> {
        let session = open_output_by_name(&self.port_name)?;
        *self = session;
        Ok(())
    }
}

/// ⭐ **枚举输出端口**（⭐ 非实时路径 ⇒ 允许分配）。
///
/// ⚠ ⭐ **零端口（⭐ 无声卡／无 MIDI 设备）⇒ 返回空 `Vec`、⭐ ⛔ 不 panic、⛔ 不阻塞**
/// （⭐ 照输入侧 `enumerate_input_ports` 的惯例）。
///
/// # Errors
///
/// ⭐ 只在 `midir` 宿主**自身**不可用时返回 [`MidiOutputError::HostUnavailable`]。
#[cfg(feature = "midi-output")]
pub fn enumerate_output_ports() -> Result<Vec<MidiPortInfo>, MidiOutputError> {
    let host = midir::MidiOutput::new("yeban-midi-io")
        .map_err(|error| MidiOutputError::HostUnavailable(error.to_string()))?;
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

/// ⭐ **连接一个输出端口**（⭐ feature `midi-output` 之下）。
///
/// # Errors
///
/// ⭐ 宿主不可用 ⇒ [`MidiOutputError::HostUnavailable`]；
/// ⭐ 端口下标越界 ⇒ [`MidiOutputError::NoSuchPort`]；
/// ⭐ `connect` 失败 ⇒ [`MidiOutputError::ConnectFailed`]。
#[cfg(feature = "midi-output")]
pub fn open_output(index: usize) -> Result<MidiOutputSession, MidiOutputError> {
    // ⚠ 下标是**枚举那一刻**的快照，热插拔后会漂移（旧下标可能连到
    // 另一台设备）。新代码请用 open_output_by_name；本入口保留给既有调用方，
    // 并在建连时把端口名一并记进会话（重连按名字，不按下标）。
    let host = midir::MidiOutput::new("yeban-midi-io")
        .map_err(|error| MidiOutputError::HostUnavailable(error.to_string()))?;
    let ports = host.ports();
    let port = ports
        .get(index)
        .ok_or(MidiOutputError::NoSuchPort { index })?
        .clone();
    let name = host
        .port_name(&port)
        .unwrap_or_else(|_| "<无法读取端口名>".to_owned());
    connect_output(host, &port, index, name)
}

/// ⭐ **按端口名**建连（⭐ 稳定身份；热插拔后下标漂移也不受影响）。
///
/// 建连时重新枚举并**按名字精确匹配**：
/// ⭐ 一个都没有 ⇒ MidiOutputError::PortNotFound；
/// ⭐ 同名多于一个 ⇒ MidiOutputError::AmbiguousPort（⛔ 不猜）。
///
/// # Errors
///
/// 宿主不可用 ⇒ HostUnavailable；端口缺失 / 重名 ⇒ PortNotFound / AmbiguousPort；connect 失败 ⇒ ConnectFailed。
#[cfg(feature = "midi-output")]
pub fn open_output_by_name(name: &str) -> Result<MidiOutputSession, MidiOutputError> {
    let host = midir::MidiOutput::new("yeban-midi-io")
        .map_err(|error| MidiOutputError::HostUnavailable(error.to_string()))?;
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
    let index = locate_port_by_name(&infos, name).map_err(|error| match error {
        super::input::MidiInputError::PortNotFound { name } => {
            MidiOutputError::PortNotFound { name }
        }
        super::input::MidiInputError::AmbiguousPort { name, matches } => {
            MidiOutputError::AmbiguousPort { name, matches }
        }
        other => MidiOutputError::HostUnavailable(other.to_string()),
    })?;
    let port = ports[index].clone();
    connect_output(host, &port, index, name.to_owned())
}

/// ⭐ 一次建连的公共尾部（⭐ 记下端口名／下标做稳定身份）。
#[cfg(feature = "midi-output")]
fn connect_output(
    host: midir::MidiOutput,
    port: &midir::MidiOutputPort,
    index: usize,
    name: String,
) -> Result<MidiOutputSession, MidiOutputError> {
    let connection = host
        .connect(port, "yeban-midi-io")
        .map_err(|error| MidiOutputError::ConnectFailed(error.to_string()))?;
    Ok(MidiOutputSession::with_sink(
        name,
        index,
        Box::new(MidirOutputSink { connection }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ⭐ 共享回环：会话与测试各持一半，记录是同一份。
    fn shared_loopback() -> (
        MidiOutputSession,
        std::sync::Arc<std::sync::Mutex<LoopbackSink>>,
    ) {
        struct SharedSink(std::sync::Arc<std::sync::Mutex<LoopbackSink>>);
        impl MidiOutputSink for SharedSink {
            fn send(&mut self, bytes: &[u8]) -> Result<(), MidiOutputError> {
                self.0.lock().expect("回环锁不中毒").send(bytes)
            }
        }
        let shared = std::sync::Arc::new(std::sync::Mutex::new(LoopbackSink::new()));
        let session = MidiOutputSession::with_sink(
            "test-port".to_owned(),
            0,
            Box::new(SharedSink(std::sync::Arc::clone(&shared))),
        );
        (session, shared)
    }

    /// 判据 ①：⭐ 构造器给出**逐字节正确**的消息（音符／CC／程序／弯音／实时）。
    #[test]
    fn constructors_produce_exact_bytes() {
        assert_eq!(
            MidiOutputMessage::note_on(0, 60, 100).map(|m| m.to_bytes()),
            Some((3, [0x90, 60, 100]))
        );
        assert_eq!(
            MidiOutputMessage::note_off(15, 60, 0).map(|m| m.to_bytes()),
            Some((3, [0x8F, 60, 0]))
        );
        assert_eq!(
            MidiOutputMessage::control_change(1, 7, 127).map(|m| m.to_bytes()),
            Some((3, [0xB1, 7, 127]))
        );
        assert_eq!(
            MidiOutputMessage::program_change(2, 5).map(|m| m.to_bytes()),
            Some((2, [0xC2, 5, 0]))
        );
        assert_eq!(
            MidiOutputMessage::pitch_bend(0, 0x2000).map(|m| m.to_bytes()),
            Some((3, [0xE0, 0x00, 0x40]))
        );
        assert_eq!(MidiOutputMessage::clock().to_bytes(), (1, [0xF8, 0, 0]));
        assert_eq!(MidiOutputMessage::start().to_bytes(), (1, [0xFA, 0, 0]));
        assert_eq!(MidiOutputMessage::continue_().to_bytes(), (1, [0xFB, 0, 0]));
        assert_eq!(MidiOutputMessage::stop().to_bytes(), (1, [0xFC, 0, 0]));
        assert_eq!(
            MidiOutputMessage::song_position_pointer(0x1234).map(|m| m.to_bytes()),
            Some((3, [0xF2, 0x34, 0x24]))
        );
    }

    /// 判据 ②：⭐ 非法值**响亮地 `None`**（⭐ 不钳制、不回退）。
    #[test]
    fn invalid_values_return_none_loudly() {
        assert_eq!(
            MidiOutputMessage::note_on(16, 60, 100),
            None,
            "通道 16 越界"
        );
        assert_eq!(MidiOutputMessage::note_on(0, 0x80, 100), None, "音高 ≥0x80");
        assert_eq!(MidiOutputMessage::note_on(0, 60, 0x80), None, "力度 ≥0x80");
        assert_eq!(MidiOutputMessage::note_off(0, 60, 0x80), None);
        assert_eq!(MidiOutputMessage::control_change(0, 0x80, 1), None);
        assert_eq!(MidiOutputMessage::control_change(0, 1, 0x80), None);
        assert_eq!(MidiOutputMessage::program_change(0, 0x80), None);
        assert_eq!(
            MidiOutputMessage::pitch_bend(0, 0x4000),
            None,
            "弯音 ＞0x3FFF"
        );
        assert_eq!(MidiOutputMessage::pitch_bend(16, 0), None);
        assert_eq!(MidiOutputMessage::song_position_pointer(0x4000), None);
    }

    /// 判据 ③：⭐ 回环字节流**逐字节等于预期**（音符 on／off、CC、24 × Clock）。
    #[test]
    fn the_loopback_byte_stream_is_exact() {
        let (mut session, shared) = shared_loopback();
        session
            .send(MidiOutputMessage::note_on(0, 60, 100).expect("合法"))
            .expect("回环不失败");
        session
            .send(MidiOutputMessage::note_off(0, 60, 0).expect("合法"))
            .expect("回环不失败");
        session
            .send(MidiOutputMessage::control_change(0, 7, 127).expect("合法"))
            .expect("回环不失败");
        for _ in 0..24 {
            session
                .send(MidiOutputMessage::clock())
                .expect("回环不失败");
        }
        let recorded = shared.lock().expect("回环锁不中毒").recorded().to_vec();
        let mut expected = vec![0x90, 60, 100, 0x80, 60, 0, 0xB0, 7, 127];
        expected.extend(std::iter::repeat_n(0xF8, 24));
        assert_eq!(recorded.len(), expected.len(), "字节数必须对得上");
        assert_eq!(recorded, expected, "字节流必须逐字节相等");
        assert_eq!(
            session.sent_messages(),
            27,
            "3 条 + 24 个 Clock = 27 条消息"
        );
        assert_eq!(session.sent_bytes(), 33, "9 + 24 = 33 字节");
        assert_eq!(session.send_errors(), 0);
    }

    /// 判据 ④：⭐ `send_raw` 的校验与 [`MidiEvent::from_message`] **同源**
    /// —— 输出的字节能原样被输入侧解析（同一条线）。
    #[test]
    fn sent_bytes_parse_back_as_input_events() {
        let (mut session, shared) = shared_loopback();
        session
            .send(MidiOutputMessage::note_on(3, 64, 90).expect("合法"))
            .expect("回环不失败");
        let recorded = shared.lock().expect("回环锁不中毒").recorded().to_vec();
        assert_eq!(recorded.len(), 3, "NoteOn 恰好三字节");
        let parsed = MidiEvent::from_message(1_000, &recorded).expect("输出字节必须可解析");
        assert_eq!(parsed.status, 0x93);
        assert_eq!(parsed.data1, 64);
        assert_eq!(parsed.data2, 90);
        assert_eq!(parsed.timestamp_us, 1_000);
    }

    /// 判据 ⑤：⭐ `send_raw` 拒绝不合法字节（⭐ 响亮，且字节**不进**发送端）。
    #[test]
    fn send_raw_rejects_invalid_bytes_loudly() {
        let (mut session, shared) = shared_loopback();
        // SysEx 不承载。
        assert!(session.send_raw(&[0xF0, 0x7E, 0x00, 0xF7]).is_err());
        // 长度与状态字节不符。
        assert!(session.send_raw(&[0x90, 60]).is_err());
        assert!(session.send_raw(&[0x90, 60, 100, 0]).is_err());
        // 数据字节最高位为 1。
        assert!(session.send_raw(&[0x90, 60, 0x80]).is_err());
        // 未定义实时 0xF9 / 0xFD。
        assert!(session.send_raw(&[0xF9]).is_err());
        assert!(session.send_raw(&[0xFD]).is_err());
        // 空消息。
        assert!(session.send_raw(&[]).is_err());
        // ⭐ 被拒的字节一条都没进回环。
        assert_eq!(
            shared.lock().expect("回环锁不中毒").recorded().len(),
            0,
            "拒收 ⇒ 零字节进发送端"
        );
        assert_eq!(session.sent_messages(), 0);
        assert_eq!(session.send_errors(), 0, "校验拒绝不计入发送失败");
        // ⭐ 合法单条仍能走。
        assert!(session.send_raw(&[0xC0, 5]).is_ok());
        assert_eq!(shared.lock().expect("回环锁不中毒").recorded(), &[0xC0, 5]);
    }

    /// 判据 ⑥：⭐ 发送端失败 ⇒ `Err` + `send_errors` +1，已发送计数不动。
    #[test]
    fn a_failing_sink_reports_loudly_and_counts() {
        struct FailingSink;
        impl MidiOutputSink for FailingSink {
            fn send(&mut self, _bytes: &[u8]) -> Result<(), MidiOutputError> {
                Err(MidiOutputError::SendFailed("test failure".to_owned()))
            }
        }
        let mut session =
            MidiOutputSession::with_sink("test-port".to_owned(), 0, Box::new(FailingSink));
        let result = session.send(MidiOutputMessage::note_on(0, 60, 100).expect("合法"));
        assert!(result.is_err(), "发送失败必须返回 Err");
        assert_eq!(session.sent_messages(), 0, "失败不计入已发送");
        assert_eq!(session.sent_bytes(), 0);
        assert_eq!(session.send_errors(), 1);
    }

    /// 判据 ⑦：⭐ `MidiOutputMessage` 是 **`Copy` 的定长结构**（⭐ 3 字节）。
    #[test]
    fn the_message_is_copy_and_fixed_size() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<MidiOutputMessage>();
        assert_eq!(
            core::mem::size_of::<MidiOutputMessage>(),
            3,
            "定长消息的大小必须被钉住（⭐ 改动即红）"
        );
    }

    /// 判据 ⑧：⭐ 回环的计数与清空口径（⭐ 消息数／字节数／清空后从零起）。
    #[test]
    fn loopback_counts_and_clears() {
        let mut sink = LoopbackSink::new();
        assert_eq!(sink.messages_sent(), 0);
        assert_eq!(sink.bytes_sent(), 0);
        assert!(sink.recorded().is_empty());
        sink.send(&[0x90, 60, 100]).expect("回环不失败");
        sink.send(&[0xF8]).expect("回环不失败");
        assert_eq!(sink.messages_sent(), 2);
        assert_eq!(sink.bytes_sent(), 4);
        assert_eq!(sink.recorded(), &[0x90, 60, 100, 0xF8]);
        sink.clear();
        assert_eq!(sink.messages_sent(), 0);
        assert_eq!(sink.bytes_sent(), 0);
        assert!(sink.recorded().is_empty());
    }

    /// 判据 ⑨：⭐ 会话的端口身份读数（⭐ 名／下标只作读数）。
    #[test]
    fn session_reports_its_port_identity() {
        let (session, _) = shared_loopback();
        assert_eq!(session.port_name(), "test-port");
        assert_eq!(session.port_index(), 0);
        assert_eq!(session.sent_messages(), 0);
        assert_eq!(session.sent_bytes(), 0);
        assert_eq!(session.send_errors(), 0);
    }

    /// 判据 ⑩：⭐ 输出侧长度表 = 输入侧表 ＋ 四条系统共同（`0xF1`／`0xF2`／
    /// `0xF3`／`0xF6`），其余 124 个状态字节**逐字相同**（输入侧表一字未动）。
    #[test]
    fn the_output_length_table_extends_the_input_table_by_exactly_four() {
        let mut differing = Vec::new();
        for status in 0x80u8..=0xFF {
            let input = MidiEvent::data_bytes_expected(status);
            let output = output_data_bytes_expected(status);
            if input != output {
                differing.push((status, input, output));
            }
        }
        assert_eq!(differing.len(), 4, "只差四条系统共同：{differing:?}");
        assert_eq!(differing[0], (0xF1, None, Some(1)));
        assert_eq!(differing[1], (0xF2, None, Some(2)));
        assert_eq!(differing[2], (0xF3, None, Some(1)));
        assert_eq!(differing[3], (0xF6, None, Some(0)));
    }
}
