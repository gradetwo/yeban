//! 物理 MIDI 输入接入 —— `crates/yeban-midi-io` [`ADR-0006`]。
//!
//! # 本 crate 的职责与边界
//!
//! ⭐ 依 `docs/adr/ADR-0006-hardware-midi-input-via-midir.md`（⭐ **`Accepted`**，⭐ 负责人
//! 2026-10-11 批准）：
//!
//! * **D1**：宿主依赖 `midir`，版本**钉死 `0.11.1`**（⭐ 许可证 MIT ⇒ 已在 `deny.toml` `allow` 内）；
//! * **D2**：⭐ **独立 crate**（本条）⇒ ⭐ 把被审计的 FFI 面带**收在一处**；
//! * **D5**：⭐ feature 名 ＝ **`midi-input`**，⭐ **默认关**（⭐ `default` 不含它）；
//! * **D6**：后端跟随 `midir` 默认（macOS `coremidi`／Linux `alsa`／Windows `windows`），
//!   ⛔ **不开 `jack`**；
//! * **D3**：⭐ `midir` 的回调是 **OS 的 MIDI 线程**（⭐ ⛔ 不是我们的音频线程），
//!   但 ⭐ **同样按红线 7 对待**：⭐ 回调内 **⛔ 零分配／⛔ 零 I/O／⛔ 不加锁** ⇒
//!   只把**定长事件**写进**构造期预分配**的无锁 SPSC 环，⭐ 由控制侧线程消费；
//!   ⭐ **复用**本仓既有的环范式（`yeban-engine` 的 `ring.rs::event_channel` /
//!   `record.rs::record_channel`），⛔ 不另造；
//! * **D4**：⭐ **必须用 `midir` 的原始时间戳**（⛔ 不启用 `avoid_timestamping`）⇒
//!   换算到 **960 PPQ**，⭐ 且**换算基准（会话起点）必须显式定义并记录**，
//!   ⛔ 不得隐式用"收到回调的时刻"。
//!
//! # 当前进度（⭐ 如实登记，⛔ 不假装整条通）
//!
//! ⭐ **已接线**（⭐ 依 **D8**：⭐ 根 `Cargo.toml` 登记 `midir` ＋ ⭐ CI 的 `deny` 作业已绿
//! ⇒ ⭐ `midir` 的真实建流与回调接线可以落）：
//!
//! * ⭐ [`ticks_from_origin_us`]（⭐ **纯函数** ⇒ 无声卡也能判）；
//! * ⭐ [`input`] 模块：⭐ 端口枚举（[`input::enumerate_input_ports`]）＋ 定长事件
//!   （[`input::MidiEvent`]）＋ 预分配无锁环（[`input::event_channel`]）＋
//!   模拟回调体（[`input::MidiEventSender::handle_message`]）＋ 会话
//!   （[`input::open_input`]／[`input::MidiInputSession`]）＋ `RSK-22` **临时**读数口径
//!   （[`input::jitter_reading`]，⭐ 标注 `待裁`）。
//! * ⭐ [`output`] 模块（T-FIX-2012328）：⭐ 端口枚举（[`output::enumerate_output_ports`]）＋
//!   定长消息（[`output::MidiOutputMessage`]）＋ 发送端（[`output::MidiOutputSink`]）＋
//!   回环（[`output::LoopbackSink`]）＋ 会话（[`output::open_output`]／
//!   [`output::MidiOutputSession`]）。⭐ 发送路径零分配（栈上组装 ＋ 一次 sink 调用）；
//!   ⭐ MIDI Clock（`0xF8`）与开始／继续／停止走同一条发送路径。
//!
//! ⚠ ⭐ **仍然断的地方（⛔ 不假装整条通）**：⭐ `midir` 的**真回调线程**在**本机与 CI
//! 都跑不到**（⭐ CI 容器无 MIDI 硬件）⇒ ⭐ 判据覆盖的是**回调体的内核**
//! （[`input::MidiEventSender::handle_message`]），⭐ 真回调与它**走同一段代码**，
//! ⭐ 但"⭐ OS 真的把字节送进来"这一层**只能在有声卡的机器上验**。
//!
//! ⚠ ⭐ **已登记的断点（与输出侧同款）**：⭐ `midir` 的
//! `build_input_stream → play → 真回调线程` 在**本机与 CI 都无法覆盖**（⭐ 本机不编该依赖、
//! ⭐ CI 容器无声卡）⇒ ⭐ 将来在**有声卡的机器**上做时，⭐ 必须一并验证：
//!
//! 1. ⭐ 事件时间戳取自 `midir` 原始时间戳（⛔ `avoid_timestamping` 保持关闭）；
//! 2. ⭐ 回调内**零分配／零 I/O／不加锁**（⭐ 用既有零分配窗口口径判）；
//! 3. ⭐ 换算基准 ＝ **显式定义的会话起点**（⭐ `origin_us`），⛔ 不是回调到达时刻；
//! 4. ⭐ ⚠ **`RSK-22` 的抖动量化口径尚未裁定**（⭐ 人类裁决：**留待实现期再裁**）⇒
//!    ⭐ **接线前必须先给出可判定的抖动读数（p50／p99／max ＋ 样本量）**，
//!    ⛔ 不得以"未裁"为由跳过读数。
//!
//! ⚠ ⭐ **输出侧仍然断的地方（与输入侧同款）**：⭐ `midir` 的
//! `MidiOutput::connect → send` 在**本机与 CI 都无法覆盖**（⭐ CI 容器无 MIDI 硬件）⇒
//! ⭐ 判据覆盖的是**发送路径的内核**（消息组装 ＋ 单条校验 ＋ 计数 ＋ 回环字节流），
//! ⭐ 真端口发送与它**走同一段代码**，⭐ 但"⭐ OS 真的把字节送出去"这一层
//! **只能在有声卡的机器上验**（真机验证需求见 T-FIX-2012328 回执）。

#![forbid(unsafe_code)]

pub mod input;
pub mod output;

pub use input::{
    DEFAULT_EVENT_CAPACITY, JitterReading, MidiEvent, MidiEventReceiver, MidiEventSender,
    MidiInputError, MidiPortInfo, event_channel, jitter_reading,
};

#[cfg(feature = "midi-input")]
pub use input::{MidiInputSession, enumerate_input_ports, open_input};

pub use output::{LoopbackSink, MidiOutputError, MidiOutputMessage, MidiOutputSink};

#[cfg(feature = "midi-output")]
pub use output::{MidiOutputSession, enumerate_output_ports, open_output, open_output_by_name};

/// 内部时间基准：**每四分音符 960 Tick**（[`MODEL-AST-001`]）。
pub const PPQ: u32 = 960;

/// 微秒 → Tick 的换算分母（1 秒 ＝ 1,000,000 µs）。
const MICROS_PER_SECOND: u64 = 1_000_000;

/// ⭐ **把 `midir` 的原始时间戳换算成 960 PPQ 的 Tick**（⭐ 纯函数 ⇒ 无声卡也能判）。
///
/// ⚠ ⭐ **`origin_us` 必须由调用方**显式**定义并记录**（⭐ 例：⭐ 会话开始时的
/// `midir` 时间戳）⇒ ⭐ **本函数 ⛔ 不接受"当前时刻"当基准**，⭐ 因为那会把
/// 线程调度延迟算进音乐时间（⭐ 那正是 `RSK-22` 要量的抖动）。
///
/// ⚠ ⭐ **速度由调用方给**（审计 #17）：本函数的前身把「1 秒 = 一个四分音符」
/// 写死（= 60 BPM），非 60 BPM 工程的录音落点整体缩放出错。本 crate **刻意**
/// 不依赖工程模型（见 `Cargo.toml`），因此只收 `bpm` 数值；带变速映射的
/// 分段走查在 `yeban_model::time_math::TempoMap::ticks_at_micros`（app 侧落点
/// 走那条）。恒定速度下本算式与模型层**逐字同形、逐位相等**（app 有交叉
/// 对账判据钉住）。
///
/// ⭐ **不 panic**：⭐ `now_us < origin_us`（⭐ 例：⭐ 时间戳回绕或起点晚于事件）⇒
/// ⭐ 返回 **0**（⭐ 饱和），⭐ ⛔ 不触发减法下溢。`bpm` 非有限或 `<= 0` ⇒
/// ⭐ 返回 `u64::MAX`（⭐ 响亮地错，⛔ 不静默回退到任何速度）。
///
/// [`MODEL-AST-001`]: ../../docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md
#[must_use]
pub fn ticks_from_origin_us(now_us: u64, origin_us: u64, bpm: f64) -> u64 {
    if !bpm.is_finite() || bpm <= 0.0 {
        return u64::MAX;
    }
    let elapsed = now_us.saturating_sub(origin_us);
    // ⭐ 求值顺序是契约的一部分：`elapsed × PPQ × bpm / (1_000_000 × 60)`，
    // 与模型层恒定速度算式逐字同形 ⇒ 同一输入逐位相等。
    #[allow(clippy::cast_precision_loss)]
    let ticks = (elapsed as f64) * (f64::from(PPQ)) * bpm / (MICROS_PER_SECOND as f64 * 60.0);
    if !ticks.is_finite() || ticks < 0.0 {
        return u64::MAX;
    }
    if ticks >= u64::MAX as f64 {
        return u64::MAX;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ticks = ticks.floor() as u64;
    ticks
}
