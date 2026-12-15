//! `midir` 真实接线（输出侧）：端口枚举 → 定长消息 → 发送 → 计数 [`ADR-0006`]。

use super::input::MidiEvent;

#[cfg(feature = "midi-output")]
use super::input::{MidiPortInfo, PortPresence, locate_port_by_name, probe_port};

/// ⭐ **定长**的 MIDI 输出消息（⭐ `Copy` ⇒ 发送路径没有所有权、⭐ 无 `Drop`）。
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
    #[must_use]
    pub fn to_bytes(&self) -> (usize, [u8; 3]) {
        let len = output_data_bytes_expected(self.status).map_or(0, |n| n + 1);
        (len, [self.status, self.data1, self.data2])
    }
}

/// ⭐ 输出侧的状态字节 ⇒ 数据字节数（⭐ 输入侧那张表**再加系统共同**）。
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
pub trait MidiOutputSink {
    /// ⭐ 发送一条已校验的字节消息。
    fn send(&mut self, bytes: &[u8]) -> Result<(), MidiOutputError>;
}

/// ⭐ **回环**：把发出的字节**原样记下来**，⭐ 不碰硬件。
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
    #[must_use]
    pub const fn send_errors(&self) -> u64 {
        self.send_errors
    }

    /// ⭐ **发送一条消息**（⭐ 栈上组装 ⇒ 零分配；失败 ⇒ 计数 +1 并返回 `Err`）。
    pub fn send(&mut self, message: MidiOutputMessage) -> Result<(), MidiOutputError> {
        let (len, bytes) = message.to_bytes();
        self.send_validated(&bytes[..len])
    }

    /// ⭐ **发送一条原始字节消息**（⭐ 先校验、再发送；校验不过 ⇒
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
    #[cfg(feature = "midi-output")]
    #[must_use]
    pub fn presence(&self) -> PortPresence {
        let ports = enumerate_output_ports().unwrap_or_default();
        probe_port(&ports, &self.port_name)
    }

    /// ⭐ 按**端口名**重连（⭐ 控制侧调用）。
    #[cfg(feature = "midi-output")]
    pub fn reconnect(&mut self) -> Result<(), MidiOutputError> {
        let session = open_output_by_name(&self.port_name)?;
        *self = session;
        Ok(())
    }
}

/// ⭐ **枚举输出端口**（⭐ 非实时路径 ⇒ 允许分配）。
#[cfg(feature = "midi-output")]
pub fn enumerate_output_ports() -> Result<Vec<MidiPortInfo>, MidiOutputError> {
    let host = midir::MidiOutput::new("yeban-midi-io")
        .map_err(|error| MidiOutputError::HostUnavailable(error.to_string()))?;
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
#[cfg(feature = "midi-output")]
pub fn open_output(index: usize) -> Result<MidiOutputSession, MidiOutputError> {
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

impl MidiOutputSink for MidiOutputSession {
    fn send(&mut self, bytes: &[u8]) -> Result<(), MidiOutputError> {
        self.send_raw(bytes)
    }
}

/// 零分配 24-PPQN MIDI Clock Master 脉冲发生器：按 BPM 与微秒推进向外部
/// 硬件输出时钟与走带消息；`accum_us` 是未满一个脉冲间隔的微秒余量
/// 累加器（跨 `advance_us` 调用保留，保证长期速率不漂移）。
#[derive(Debug, Clone)]
pub struct MidiClockMaster {
    running: bool,
    accum_us: f64,
    pulses_sent: u64,
}

impl Default for MidiClockMaster {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiClockMaster {
    /// 构造空闲态 MIDI Clock Master。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            running: false,
            accum_us: 0.0,
            pulses_sent: 0,
        }
    }

    /// 启动外部硬件走带（发送 `0xFA`）。
    pub fn start<S: MidiOutputSink>(&mut self, sink: &mut S) -> Result<(), MidiOutputError> {
        self.running = true;
        self.accum_us = 0.0;
        self.pulses_sent = 0;
        sink.send(&[0xFA])
    }

    /// 继续外部硬件走带（发送 `0xFB`）。
    pub fn continue_play<S: MidiOutputSink>(
        &mut self,
        sink: &mut S,
    ) -> Result<(), MidiOutputError> {
        self.running = true;
        sink.send(&[0xFB])
    }

    /// 停止外部硬件走带（发送 `0xFC`）。
    pub fn stop<S: MidiOutputSink>(&mut self, sink: &mut S) -> Result<(), MidiOutputError> {
        self.running = false;
        self.accum_us = 0.0;
        sink.send(&[0xFC])
    }

    /// 按经过的微秒数与当前 BPM 推进并发送应触发的 `0xF8` 时钟脉冲，返回本次发送脉冲数。
    pub fn advance_us<S: MidiOutputSink>(
        &mut self,
        elapsed_us: u64,
        bpm: f64,
        sink: &mut S,
    ) -> Result<u64, MidiOutputError> {
        if !self.running || !bpm.is_finite() || bpm <= 0.0 {
            return Ok(0);
        }
        let us_per_pulse = 60_000_000.0 / (24.0 * bpm);
        self.accum_us += elapsed_us as f64;
        let mut sent = 0_u64;
        while self.accum_us >= us_per_pulse {
            self.accum_us -= us_per_pulse;
            sink.send(&[0xF8])?;
            self.pulses_sent = self.pulses_sent.saturating_add(1);
            sent += 1;
        }
        Ok(sent)
    }

    /// 是否处于运行态。
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// 累计已发送的 `0xF8` 脉冲数。
    #[must_use]
    pub const fn pulses_sent(&self) -> u64 {
        self.pulses_sent
    }
}

#[cfg(test)]
mod midi_clock_master_tests {
    use super::*;

    #[test]
    fn emits_24_pulses_per_beat_at_120_bpm() {
        let mut master = MidiClockMaster::new();
        let mut sink = LoopbackSink::new();
        master.start(&mut sink).expect("start");
        let sent = master
            .advance_us(500_000, 120.0, &mut sink)
            .expect("advance");
        assert_eq!(sent, 24);
        assert_eq!(master.pulses_sent(), 24);
        master.stop(&mut sink).expect("stop");
        assert!(!master.is_running());
    }
}
