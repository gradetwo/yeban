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
    /// 通道压力 / 触后（`0xDn`，用于 MPE 每通道力度表达）。
    ChannelPressure {
        /// MIDI 通道（`0..=15`）。
        channel: u8,
        /// 通道压力值（`0..=127`）。
        pressure: u8,
    },
    /// ⭐ **不是**音符、也不是 CC / 弯音 / 通道压力（程序改变 / 实时 / 系统）——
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
        0xD0 => NoteAction::ChannelPressure {
            channel: event.status & 0x0F,
            pressure: pitch,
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
        NoteAction::ChannelPressure { channel, pressure } => Some(EngineEvent::MpeExpression {
            track,
            channel,
            pitch_bend_semitones: 0.0,
            pressure: f32::from(pressure) / 127.0,
            slide: 0.0,
        }),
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

/// MPE 每通道 3 轴（弯音/压力/滑音 CC74）的当前值。
#[derive(Clone, Copy, Default)]
struct MpeAxisState {
    pitch_bend_semitones: f32,
    pressure: f32,
    slide: f32,
}

/// ⭐ **跨批保留的 MPE 三轴状态**（T-FIX-2019890）：轴更新发的是整表
/// [`EngineEvent::MpeExpression`]，引擎整表覆写——状态若每批从全零重建，
/// 上一批的压力会在下一批任一轴更新时以 0 发出被清零。调用方持有本状态
/// 跨批传入（会话/泵状态），16 通道零分配。
#[derive(Clone, Copy, Default)]
pub struct MpePumpState {
    channels: [MpeAxisState; 16],
}

/// ⭐ 泵的**核心**：从 `source` 搬运**一批**（至多 [`PUMP_CHUNK`] 条）并按到达顺序交给
#[must_use]
pub fn pump_once_with<S, F>(
    source: &mut S,
    track: EntityId,
    mpe: &mut MpePumpState,
    mut publish: F,
) -> LivePumpReport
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
    // MPE 每通道 3 轴状态在调用方持有的 MpePumpState 里跨批保留（A3）：
    // 成员通道 1..=15 默认 ±48 半音弯音范围，主通道 0 默认 ±2 半音。
    const MPE_SLIDE_CC: u8 = 74;
    let mpe_channels = &mut mpe.channels;
    let mut outgoing = [EngineEvent::IDLE; PUMP_CHUNK * 2];
    let mut mapped = 0_usize;
    for event in &incoming[..popped] {
        let channel = event.status & 0x0F;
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
                if controller == MPE_SLIDE_CC {
                    let st = &mut mpe_channels[usize::from(channel)];
                    st.slide = f32::from(value) / 127.0;
                    outgoing[mapped] = EngineEvent::MpeExpression {
                        track,
                        channel,
                        pitch_bend_semitones: st.pitch_bend_semitones,
                        pressure: st.pressure,
                        slide: st.slide,
                    };
                    mapped = mapped.saturating_add(1);
                }
            }
            NoteAction::PitchBend { value14 } => {
                let wheel = ((value14 & 0x3FFF) >> 7) as u8;
                outgoing[mapped] = EngineEvent::PitchBend { track, wheel };
                mapped = mapped.saturating_add(1);
                report.pitch_bends = report.pitch_bends.saturating_add(1);
                let bend_range = if channel == 0 { 2.0_f32 } else { 48.0_f32 };
                let normalized = (f32::from(value14 & 0x3FFF) - 8192.0) / 8192.0;
                let st = &mut mpe_channels[usize::from(channel)];
                st.pitch_bend_semitones = normalized * bend_range;
                outgoing[mapped] = EngineEvent::MpeExpression {
                    track,
                    channel,
                    pitch_bend_semitones: st.pitch_bend_semitones,
                    pressure: st.pressure,
                    slide: st.slide,
                };
                mapped = mapped.saturating_add(1);
            }
            NoteAction::ChannelPressure { channel, pressure } => {
                let st = &mut mpe_channels[usize::from(channel)];
                st.pressure = f32::from(pressure) / 127.0;
                outgoing[mapped] = EngineEvent::MpeExpression {
                    track,
                    channel,
                    pitch_bend_semitones: st.pitch_bend_semitones,
                    pressure: st.pressure,
                    slide: st.slide,
                };
                mapped = mapped.saturating_add(1);
            }
            NoteAction::NotANote => {
                // 时钟/走带字节与无轨分支同口径豁免（classify_live_event 唯一判定）：
                // 从时钟每拍 24 个 0xF8，计入 ignored 会把「不支持 N」警告刷虚高。
                if classify_live_event(event) != LiveEventDisposition::Clock {
                    report.ignored = report.ignored.saturating_add(1);
                }
            }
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
    mpe: &mut MpePumpState,
    host: &mut EngineHost,
) -> LivePumpReport {
    pump_once_with(source, track, mpe, |batch| host.send_engine_events(batch))
}

/// ⭐ **连续泵到（当下）环空**：反复 [`pump_once`] 直到一次都没弹出。
#[must_use]
pub fn pump_available(
    receiver: &mut MidiEventReceiver,
    track: EntityId,
    mpe: &mut MpePumpState,
    host: &mut EngineHost,
) -> LivePumpReport {
    let mut total = LivePumpReport::default();
    loop {
        let step = pump_once(receiver, track, mpe, host);
        let drained = step.drained;
        total.merge(&step);
        if drained == 0 {
            return total;
        }
    }
}

/// 实时 MIDI 时钟泵结果。
#[derive(Debug, Clone, Default)]
pub struct LiveMidiSyncReport {
    /// 外部时钟检测到的最新 BPM（若本次收到时钟脉冲）。
    pub clock_bpm: Option<f64>,
}

/// 在实时 MIDI 泵中同步驱动外部 24-PPQN 时钟跟踪器。
pub fn process_live_sync(
    events: &[MidiEvent],
    clock: &mut yeban_midi_io::MidiClockTracker,
) -> LiveMidiSyncReport {
    let mut report = LiveMidiSyncReport::default();
    for &event in events {
        if let Some(yeban_midi_io::MidiClockMessage::TimingClock) = clock.observe(event) {
            report.clock_bpm = clock.bpm();
        }
    }
    report
}

/// 无目标轨时一条实时事件的去向（裁决 4294 / 审计 274 I3）。
///
/// 时钟/走带字节（`0xF8` / `0xFA` / `0xFB` / `0xFC`）由 `MidiClockTracker` 消费，
/// **不得**计入「已忽略」计数：从时钟每拍 24 个 `0xF8`，照单全收会把「已忽略 N」
/// 刷成天文数字，与「正在同步」自相矛盾。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveEventDisposition {
    /// 时钟/走带字节：进同步跟踪器，不进忽略计数。
    Clock,
    /// 控制改变（`0xBn`）：交给 MIDI Learn。
    ControlChange,
    /// 其余事件：无目标轨时确实被忽略。
    Ignored,
}

/// 判定一条实时事件的去向（**唯一**处定义，泵与判据共用）。
#[must_use]
pub fn classify_live_event(event: &MidiEvent) -> LiveEventDisposition {
    if yeban_midi_io::MidiClockMessage::from_status(event.status).is_some() {
        return LiveEventDisposition::Clock;
    }
    match note_action(*event) {
        NoteAction::ControlChange { .. } => LiveEventDisposition::ControlChange,
        _ => LiveEventDisposition::Ignored,
    }
}

#[cfg(test)]
mod live_event_disposition_tests {
    use super::{
        LiveEventDisposition, LiveEventSource, MpePumpState, classify_live_event, pump_once_with,
    };
    use yeban_midi_io::MidiEvent;

    fn event(status: u8) -> MidiEvent {
        MidiEvent {
            timestamp_us: 0,
            status,
            data1: 0,
            data2: 0,
        }
    }

    #[test]
    fn clock_and_transport_bytes_are_not_counted_as_ignored() {
        // 裁决 4294 / 审计 274 I3：从时钟工作时每拍 24 个 0xF8 被计入「已忽略 N」，
        // 与「正在同步」自相矛盾；时钟/走带字节必须归 Clock，不进忽略计数。
        for status in [0xF8_u8, 0xFA, 0xFB, 0xFC] {
            assert_eq!(
                classify_live_event(&event(status)),
                LiveEventDisposition::Clock,
                "0x{status:02X} 是时钟/走带字节，不能算被忽略"
            );
        }
        assert_eq!(
            classify_live_event(&event(0xB0)),
            LiveEventDisposition::ControlChange,
            "控制改变走 MIDI Learn，不算忽略"
        );
        assert_eq!(
            classify_live_event(&event(0x90)),
            LiveEventDisposition::Ignored,
            "无目标轨时的音符事件才是真的被忽略"
        );
    }

    struct VecSource(std::collections::VecDeque<MidiEvent>);

    impl LiveEventSource for VecSource {
        fn pop(&mut self) -> Option<MidiEvent> {
            self.0.pop_front()
        }
        fn dropped_events(&self) -> u64 {
            0
        }
        fn unsupported_messages(&self) -> u64 {
            0
        }
    }

    #[test]
    fn tracked_pump_exempts_clock_bytes_but_counts_unsupported() {
        // 有轨路径与无轨分支同口径：时钟/走带字节不进 ignored，
        // 真不支持的消息（程序改变 0xC0）仍计数。
        let mut source = VecSource(
            [0xFA_u8, 0xF8, 0xF8, 0xFB, 0xFC, 0xC0]
                .into_iter()
                .map(event)
                .collect(),
        );
        let report = pump_once_with(
            &mut source,
            yeban_model::EntityId::new(),
            &mut MpePumpState::default(),
            |_| 0,
        );
        assert_eq!(report.drained, 6);
        assert_eq!(report.ignored, 1, "只有程序改变算被忽略");
    }
}

#[cfg(test)]
mod mpe_live_tests {
    use super::*;

    #[test]
    fn channel_pressure_maps_to_mpe_expression() {
        let ev = MidiEvent {
            timestamp_us: 1000,
            status: 0xD2,
            data1: 96,
            data2: 0,
        };
        assert_eq!(
            note_action(ev),
            NoteAction::ChannelPressure {
                channel: 2,
                pressure: 96
            }
        );
        let mapped = engine_event_for(ev, EntityId::new());
        assert!(matches!(
            mapped,
            Some(EngineEvent::MpeExpression {
                channel: 2,
                pressure,
                ..
            }) if (pressure - 96.0 / 127.0).abs() < 1e-4
        ));
    }

    struct VecSource(std::collections::VecDeque<MidiEvent>);

    impl LiveEventSource for VecSource {
        fn pop(&mut self) -> Option<MidiEvent> {
            self.0.pop_front()
        }
        fn dropped_events(&self) -> u64 {
            0
        }
        fn unsupported_messages(&self) -> u64 {
            0
        }
    }

    fn ev(status: u8, data1: u8, data2: u8) -> MidiEvent {
        MidiEvent {
            timestamp_us: 0,
            status,
            data1,
            data2,
        }
    }

    #[test]
    fn mpe_axis_state_survives_across_pump_batches() {
        // T-FIX-2019890 F1：第一批设压力、第二批只弯音——第二批整表
        // MpeExpression 必须带回上一批压力，不得以 0 清零（旧代码每批
        // 全零重建，此判据在旧代码上失败）。
        let track = EntityId::new();
        let mut mpe = MpePumpState::default();
        let mut first = VecSource([ev(0xD2, 96, 0)].into_iter().collect());
        let mut seen: Vec<EngineEvent> = Vec::new();
        let _ = pump_once_with(&mut first, track, &mut mpe, |batch| {
            seen.extend_from_slice(batch);
            batch.len()
        });
        // 第二批：通道 2 弯音到最大值（14 位 16383）。
        let mut second = VecSource([ev(0xE2, 0x7F, 0x7F)].into_iter().collect());
        let _ = pump_once_with(&mut second, track, &mut mpe, |batch| {
            seen.extend_from_slice(batch);
            batch.len()
        });
        let expressions: Vec<(f32, f32, f32)> = seen
            .iter()
            .filter_map(|event| match event {
                EngineEvent::MpeExpression {
                    channel: 2,
                    pitch_bend_semitones,
                    pressure,
                    slide,
                    ..
                } => Some((*pitch_bend_semitones, *pressure, *slide)),
                _ => None,
            })
            .collect();
        assert_eq!(expressions.len(), 2, "两批各发一条整表表情");
        assert!(
            (expressions[0].1 - 96.0 / 127.0).abs() < 1e-4,
            "第一批压力入表"
        );
        assert!(
            expressions[1].0 > 47.0,
            "第二批弯音接近成员通道 +48 半音，实得 {}",
            expressions[1].0
        );
        assert!(
            (expressions[1].1 - 96.0 / 127.0).abs() < 1e-4,
            "跨批压力不得被清零，实得 {}",
            expressions[1].1
        );
    }
}
