//! ⭐ **连续性**：把**已经解析好的** MIDI 事件在**到达的那一刻**泵进引擎的音符路径。

use yeban_engine::ring::EngineEvent;
use yeban_model::EntityId;

use crate::engine_host::EngineHost;

pub use yeban_midi_io::{MidiEvent, MidiEventReceiver, MidiEventSender, event_channel};

/// ⭐ 一次泵最多搬运的条数（环 ⇒ 环）。
pub const PUMP_CHUNK: usize = 128;

/// 临时缓冲的填充值（⚠ 只有在"环里没有事件"时留在缓冲里，⛔ 永不被当作一条事件读）。
const EMPTY_MIDI_EVENT: MidiEvent = MidiEvent {
    timestamp_us: 0,
    status: 0,
    data1: 0,
    data2: 0,
};

/// ⭐ 一条 MIDI 事件在**音符路径**上的身份（[`crate::midi_notes::pair_notes`] 的判定，
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteAction {
    /// 音符开（`0x9n` 且力度 > 0）。
    On {
        /// MIDI 音高（`data1 & 0x7F`）。
        pitch: u8,
        /// MIDI 力度（`data2 & 0x7F`，⚠ 恒 > 0 ⇒ 是一个**真的**按下的音符）。
        velocity: u8,
    },
    /// 音符关：`0x8n`，**以及** `0x9n` 且力度 == 0（⭐ running status 的常见写法）。
    Off {
        /// MIDI 音高（`data1 & 0x7F`）。
        pitch: u8,
    },
    /// ⭐ **控制改变（`0xBn`）**（任务单 `#107`）：`data1` = 控制器号、`data2` = 值。
    ControlChange {
        /// MIDI 控制器号（`data1 & 0x7F`）。
        controller: u8,
        /// 控制器值（`data2 & 0x7F`）。
        value: u8,
    },
    /// ⭐ **弯音轮（`0xEn`，任务单 `#136`）**：`data1` = LSB、`data2` = MSB（各 7 位）。
    PitchBend {
        /// 14 位原始值（`data2 << 7 | data1`，0..=16383）。
        value14: u16,
    },
    /// ⭐ **不是**音符、也不是 CC / 弯音（触后 / 程序改变 / 实时 / 系统）——
    NotANote,
}

/// ⭐ **一条已解析的 MIDI 事件 ⇒ 它在音符路径上的身份**（纯函数：零 I/O、零状态）。
#[must_use]
pub fn note_action(event: MidiEvent) -> NoteAction {
    let pitch = event.data1 & 0x7F;
    let velocity = event.data2 & 0x7F;
    match event.status & 0xF0 {
        0x90 if velocity > 0 => NoteAction::On { pitch, velocity },
        0x90 | 0x80 => NoteAction::Off { pitch },
        0xB0 => NoteAction::ControlChange {
            controller: pitch,
            value: velocity,
        },
        0xE0 => NoteAction::PitchBend {
            value14: (u16::from(velocity) << 7) | u16::from(pitch),
        },
        _ => NoteAction::NotANote,
    }
}

/// ⭐ **一条 MIDI 事件 ⇒ 引擎事件**（`None` ＝ 不是音符也不是 CC ⇒ 调用方**计数**，
#[must_use]
pub fn engine_event_for(event: MidiEvent, track: EntityId) -> Option<EngineEvent> {
    match note_action(event) {
        NoteAction::On { pitch, velocity } => Some(EngineEvent::NoteOn {
            track,
            pitch,
            velocity,
        }),
        NoteAction::Off { pitch } => Some(EngineEvent::NoteOff { track, pitch }),
        NoteAction::ControlChange { controller, value } => {
            Some(EngineEvent::ControlChange { controller, value })
        }
        NoteAction::PitchBend { value14 } => {
            let wheel = ((value14 & 0x3FFF) >> 7) as u8;
            Some(EngineEvent::PitchBend { track, wheel })
        }
        NoteAction::NotANote => None,
    }
}

/// ⭐ 一次泵的**全部读数**（⚠ 每一条被忽略的消息也要**计数**，⛔ 不静默丢）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LivePumpReport {
    /// 从 [`MidiEventReceiver`] 弹出并**分类过**的 MIDI 事件条数
    pub drained: usize,
    /// 映射成 [`EngineEvent::NoteOn`] 的条数。
    pub note_ons: usize,
    /// 映射成 [`EngineEvent::NoteOff`] 的条数（⭐ **含**力度 0 的 `0x9n`）。
    pub note_offs: usize,
    /// ⭐ 映射成 [`EngineEvent::ControlChange`] 的条数（任务单 `#107`）。
    pub control_changes: usize,
    /// ⭐ 映射成 [`EngineEvent::PitchBend`] 的条数（任务单 `#136`）。
    pub pitch_bends: usize,
    /// ⭐ **非音符、也非 CC / 弯音** 的消息条数（弯音 / 触后 / 程序改变 / 实时 / 系统）
    pub ignored: usize,
    /// 真的写进引擎环的事件条数（⛔ 不是"打算写"的条数）。
    pub published: usize,
    /// ⭐ 批量发布**调用次数**（⛔ 不是事件条数）。
    pub publishes: usize,
    /// ⭐ 映射出来却**没写进环**的条数（环满 ⇒ `publish` 返回的条数 < 批长度）。
    pub refused: usize,
    /// ⭐ **MIDI 环自己丢的**条数（环满 ⇒ `yeban-midi-io` 侧的共享计数，累计值）。
    pub midi_dropped: u64,
    /// ⭐ **本仓不承载的**消息条数（系统专用 / 可变长 —— 它们在 `yeban-midi-io` 侧就没进环，
    pub unsupported: u64,
}

impl LivePumpReport {
    /// 映射出来的**引擎事件**总数（音符开 ＋ 音符关 ＋ CC；＝ `published + refused`
    #[must_use]
    pub const fn mapped(&self) -> usize {
        self.note_ons
            .saturating_add(self.note_offs)
            .saturating_add(self.control_changes)
            .saturating_add(self.pitch_bends)
    }

    /// ⭐ 把另一次泵的读数**并进来**（连续泵的分段读数合账）。
    pub fn merge(&mut self, step: &Self) {
        self.drained = self.drained.saturating_add(step.drained);
        self.note_ons = self.note_ons.saturating_add(step.note_ons);
        self.note_offs = self.note_offs.saturating_add(step.note_offs);
        self.control_changes = self.control_changes.saturating_add(step.control_changes);
        self.pitch_bends = self.pitch_bends.saturating_add(step.pitch_bends);
        self.ignored = self.ignored.saturating_add(step.ignored);
        self.published = self.published.saturating_add(step.published);
        self.publishes = self.publishes.saturating_add(step.publishes);
        self.refused = self.refused.saturating_add(step.refused);
        self.midi_dropped = step.midi_dropped;
        self.unsupported = step.unsupported;
    }

    /// 一行可读摘要（CLI / 判据都读它；⭐ 分子/分母明说"写进去几条 / 映射出几条"）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "midi-live: drained={} note-ons={} note-offs={} control-changes={} pitch-bends={} ignored={} \
             published={}/{} publishes={} refused={} midi-dropped={} unsupported={}",
            self.drained,
            self.note_ons,
            self.note_offs,
            self.control_changes,
            self.pitch_bends,
            self.ignored,
            self.published,
            self.mapped(),
            self.publishes,
            self.refused,
            self.midi_dropped,
            self.unsupported,
        )
    }
}

/// ⭐ **可泵的事件源**：泵只要求"能逐条弹出 + 两边的丢都读得到"。
pub trait LiveEventSource {
    /// ⭐ 弹出**此刻**已到达的下一条事件（`None` ＝ 现在没有）。
    fn pop(&mut self) -> Option<MidiEvent>;
    /// ⭐ 环满丢弃的事件条数（**累计**读数，⛔ 读它不消费）。
    fn dropped_events(&self) -> u64;
    /// ⭐ 本仓不承载的消息条数（**累计**读数）。
    fn unsupported_messages(&self) -> u64;
}

impl LiveEventSource for MidiEventReceiver {
    fn pop(&mut self) -> Option<MidiEvent> {
        MidiEventReceiver::pop(self)
    }

    fn dropped_events(&self) -> u64 {
        MidiEventReceiver::dropped_events(self)
    }

    fn unsupported_messages(&self) -> u64 {
        MidiEventReceiver::unsupported_messages(self)
    }
}

/// ⭐ 泵的**核心**：从 `source` 搬运**一批**（至多 [`PUMP_CHUNK`] 条）并按到达顺序交给
#[must_use]
pub fn pump_once_with<S, F>(source: &mut S, track: EntityId, mut publish: F) -> LivePumpReport
where
    S: LiveEventSource + ?Sized,
    F: FnMut(&[EngineEvent]) -> usize,
{
    let mut incoming = [EMPTY_MIDI_EVENT; PUMP_CHUNK];
    let mut popped = 0_usize;
    while popped < PUMP_CHUNK {
        match source.pop() {
            Some(event) => {
                incoming[popped] = event;
                popped = popped.saturating_add(1);
            }
            None => break,
        }
    }

    let mut report = LivePumpReport {
        drained: popped,
        ..LivePumpReport::default()
    };
    let mut outgoing = [EngineEvent::IDLE; PUMP_CHUNK];
    let mut mapped = 0_usize;
    for event in &incoming[..popped] {
        match note_action(*event) {
            NoteAction::On { pitch, velocity } => {
                outgoing[mapped] = EngineEvent::NoteOn {
                    track,
                    pitch,
                    velocity,
                };
                mapped = mapped.saturating_add(1);
                report.note_ons = report.note_ons.saturating_add(1);
            }
            NoteAction::Off { pitch } => {
                outgoing[mapped] = EngineEvent::NoteOff { track, pitch };
                mapped = mapped.saturating_add(1);
                report.note_offs = report.note_offs.saturating_add(1);
            }
            NoteAction::ControlChange { controller, value } => {
                outgoing[mapped] = EngineEvent::ControlChange { controller, value };
                mapped = mapped.saturating_add(1);
                report.control_changes = report.control_changes.saturating_add(1);
            }
            NoteAction::PitchBend { value14 } => {
                let wheel = ((value14 & 0x3FFF) >> 7) as u8;
                outgoing[mapped] = EngineEvent::PitchBend { track, wheel };
                mapped = mapped.saturating_add(1);
                report.pitch_bends = report.pitch_bends.saturating_add(1);
            }
            NoteAction::NotANote => report.ignored = report.ignored.saturating_add(1),
        }
    }

    if mapped > 0 {
        let published = publish(&outgoing[..mapped]);
        report.published = published.min(mapped);
        report.refused = mapped.saturating_sub(report.published);
        report.publishes = 1;
    }

    report.midi_dropped = source.dropped_events();
    report.unsupported = source.unsupported_messages();
    report
}

/// ⭐ **产品绑定**：一次泵 ⇒ 既有的 [`EngineHost::send_engine_events`]（UI→引擎 SPSC）。
#[must_use]
pub fn pump_once<S: LiveEventSource>(
    source: &mut S,
    track: EntityId,
    host: &mut EngineHost,
) -> LivePumpReport {
    pump_once_with(source, track, |batch| host.send_engine_events(batch))
}

/// ⭐ **连续泵到（当下）环空**：反复 [`pump_once`] 直到一次都没弹出。
#[must_use]
pub fn pump_available(
    receiver: &mut MidiEventReceiver,
    track: EntityId,
    host: &mut EngineHost,
) -> LivePumpReport {
    let mut total = LivePumpReport::default();
    loop {
        let step = pump_once(receiver, track, host);
        let drained = step.drained;
        total.merge(&step);
        if drained == 0 {
            return total;
        }
    }
}

/// 一条 MIDI Learn 硬件映射：把 `(channel, controller)` 绑定到任意自动化目标与物理值域。
#[derive(Debug, Clone, PartialEq)]
pub struct MidiLearnBinding {
    /// MIDI 通道（`0..=15`；`None` 表示全通道响应）。
    pub channel: Option<u8>,
    /// MIDI CC 控制器编号（`0..=127`）。
    pub controller: u8,
    /// 映射到的工程自动化目标（音轨/效果器参数/宏旋钮等）。
    pub target: yeban_model::AutomationTarget,
    /// `value = 0` 时对应的物理参数下限。
    pub min_value: f32,
    /// `value = 127` 时对应的物理参数上限。
    pub max_value: f32,
}

impl MidiLearnBinding {
    /// 将 7-bit CC 数值线性映射到 `[min_value, max_value]`。
    #[must_use]
    pub fn map_value(&self, cc_value: u8) -> f32 {
        let t = f32::from(cc_value & 0x7F) / 127.0;
        self.min_value + (self.max_value - self.min_value) * t
    }
}

/// 硬件控制器 MIDI Learn 映射表：支持武装学习（捕获下一条 CC）与实时路由解析。
#[derive(Debug, Clone, Default)]
pub struct MidiLearnTable {
    armed: Option<(yeban_model::AutomationTarget, f32, f32)>,
    bindings: Vec<MidiLearnBinding>,
}

impl MidiLearnTable {
    /// 构造空的 MIDI Learn 表。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            armed: None,
            bindings: Vec::new(),
        }
    }

    /// 武装学习模式：等待下一条进来的 MIDI CC 消息并绑定到 `target`。
    pub fn arm(&mut self, target: yeban_model::AutomationTarget, min_value: f32, max_value: f32) {
        self.armed = Some((target, min_value, max_value));
    }

    /// 取消学习武装。
    pub fn disarm(&mut self) {
        self.armed = None;
    }

    /// 当前是否处于学习武装态。
    #[must_use]
    pub const fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    /// 查看当前全部映射。
    #[must_use]
    pub fn bindings(&self) -> &[MidiLearnBinding] {
        &self.bindings
    }

    /// 喂入一条原始 `MidiEvent`：若处于武装态且收到 CC 则完成绑定，否则解析匹配的 `(target, value)`。
    pub fn handle_event(
        &mut self,
        event: MidiEvent,
    ) -> Option<(yeban_model::AutomationTarget, f32)> {
        if (event.status & 0xF0) != 0xB0 {
            return None;
        }
        let channel = event.status & 0x0F;
        let controller = event.data1 & 0x7F;
        let cc_value = event.data2 & 0x7F;

        if let Some((target, min_value, max_value)) = self.armed.take() {
            self.bindings.retain(|b| {
                !(b.controller == controller && (b.channel.is_none() || b.channel == Some(channel)))
            });
            let binding = MidiLearnBinding {
                channel: Some(channel),
                controller,
                target: target.clone(),
                min_value,
                max_value,
            };
            let mapped = binding.map_value(cc_value);
            self.bindings.push(binding);
            return Some((target, mapped));
        }

        self.bindings
            .iter()
            .find(|b| b.controller == controller && b.channel.is_none_or(|ch| ch == channel))
            .map(|b| (b.target.clone(), b.map_value(cc_value)))
    }
}
