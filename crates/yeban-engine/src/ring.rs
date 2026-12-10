//! UI/模型线程 → 音频线程的**批量**无锁 SPSC 事件通道。

use rtrb::{Consumer, Producer, RingBuffer};
use yeban_model::{EntityId, LaunchQuantization, TimeSignature};

/// 事件通道的默认容量（条）。够覆盖一整个 60Hz UI 帧的参数洪峰。
pub const DEFAULT_EVENT_CAPACITY: usize = 1024;

/// 音频线程侧建议的栈上临时事件缓冲长度。
pub const SCRATCH_EVENTS: usize = 128;

/// 参数地址：实体 + 槽位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParamAddress {
    /// 承载参数的实体（音轨 / 设备）。
    pub entity: EntityId,
    /// 该实体内部的参数槽位。
    pub slot: u16,
}

impl ParamAddress {
    /// 构造一个参数地址。
    #[must_use]
    pub const fn new(entity: EntityId, slot: u16) -> Self {
        Self { entity, slot }
    }
}

/// 走带（transport）命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportCommand {
    /// 开始播放（从当前位置）。
    Play,
    /// 停住（保留当前位置）。
    Stop,
    /// 暂停（与 [`TransportCommand::Stop`] 在本状态机里是同一件事：保留当前位置）。
    Pause,
    /// 定位到指定 tick（960 PPQ，见 `yeban_model::PPQ`）。
    SeekTicks(u64),
    /// 回编曲：在 `at_tick` 把播放权交回编曲时间轴（到点原子切换，位置不回零）。
    HandoffToTimeline {
        /// 生效 tick（960 PPQ；调用方按量化档从当前播放头算出）。
        at_tick: u64,
    },
}

/// 音频线程可消费的事件。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EngineEvent {
    /// 空事件：临时缓冲的填充值，音频线程收到后不做任何事。
    Idle,
    /// 设置一个参数值（已归一化 / 已是目标域值，由模型层负责换域）。
    SetParam {
        /// 目标参数地址。
        target: ParamAddress,
        /// 目标值。
        value: f32,
    },
    /// 走带控制。
    Transport {
        /// 命令。
        command: TransportCommand,
    },
    /// 音符开（pitch 0..=127，velocity 0..=127）。
    NoteOn {
        /// 目标音轨。
        track: EntityId,
        /// MIDI 音高。
        pitch: u8,
        /// MIDI 力度。
        velocity: u8,
    },
    /// 音符关。
    NoteOff {
        /// 目标音轨。
        track: EntityId,
        /// MIDI 音高。
        pitch: u8,
    },
    /// ⭐ **MIDI 弯音轮（`0xE0`）**（任务单 `#136`）：把实时会话的弯音轮值推进一步。
    PitchBend {
        /// 目标轨（与 `NoteOn` 同一条路由）。
        track: EntityId,
        /// 7 位轮值（`0..=127`；`64` ⇒ 音分 `0`）。
        wheel: u8,
    },
    /// MPE 每通道/每音符多维表达（弯音半音偏移、压力与 CC74 滑音）。
    MpeExpression {
        /// 目标音轨。
        track: EntityId,
        /// MPE 成员通道（`0..=15`）。
        channel: u8,
        /// 弯音半音偏移（典型范围 `-48.0..=48.0`）。
        pitch_bend_semitones: f32,
        /// 通道压力 / 触后（`0.0..=1.0`）。
        pressure: f32,
        /// 滑音 / 音色（CC74，`0.0..=1.0`）。
        slide: f32,
    },
    /// ⭐ **MIDI 控制改变（CC）**（任务单 `#107`）：把会话运行态的全局 CC 表推进一步。
    ControlChange {
        /// MIDI 控制器号（`0..=127`）。
        controller: u8,
        /// 控制器值（`0..=127`）。
        value: u8,
    },
    /// ⭐ **逐轨 MIDI 控制改变（CC）**（HD-65）：仅推进指定轨道的独立 CC 表，绝不跨轨串扰。
    TrackControlChange {
        /// 目标音轨。
        track: EntityId,
        /// MIDI 控制器号（`0..=127`）。
        controller: u8,
        /// 控制器值（`0..=127`）。
        value: u8,
    },
    /// ⭐ 任务单 `#283`：**一次量化场景启动请求**（控制面 → 实时侧）。
    SceneLaunch {
        /// 目标场景身份（只作读数）。
        scene_id: Option<EntityId>,
        /// 该场景的 tempo 覆盖（BPM）。
        tempo_bpm: f64,
        /// 量化档（`Off` ⇒ 当前帧立即生效）。
        quantization: LaunchQuantization,
        /// 引擎快照里没有拍号 ⇒ 由控制面给出（与 `queue_scene_launch` 的入参同源）。
        time_signature: TimeSignature,
    },
    /// ⭐ **逐格片段激发**：设备腿里宿主已把只含目标片段的快照发布到已挂的
    ClipLaunch {
        /// 生效 tick（量化边界）。
        switch_tick: u64,
        /// 结束 tick（片段时值末尾）。
        end_tick: u64,
        /// 工程拍号（引擎快照里没有；仅用于诊断/未来边界扩展）。
        time_signature: TimeSignature,
        /// 走带停住时是否在量化点起播（与场景启动的 `start_transport` 同义）。
        start_transport: bool,
    },
    /// ⭐ **频段独奏（Songmap follow-ons (a)）**：监听总线临时挂带通，只放过一个频段。
    BandSolo {
        /// 独奏的频段下标（0..8，Sub → Air）；`None` = 关闭独奏。
        band: Option<u8>,
    },
}

impl EngineEvent {
    /// 临时缓冲的推荐填充值（见 [`SCRATCH_EVENTS`]）。
    pub const IDLE: Self = Self::Idle;

    /// 该事件是否是空事件。
    #[must_use]
    pub fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    /// 该事件携带的参数目标（若适用）。
    #[must_use]
    pub fn param_target(&self) -> Option<ParamAddress> {
        match self {
            Self::SetParam { target, .. } => Some(*target),
            _ => None,
        }
    }
}

/// 事件通道的生产端（UI / 模型线程）。
#[derive(Debug)]
pub struct EventSender {
    producer: Producer<EngineEvent>,
    bulk_push_calls: u64,
    events_pushed: u64,
}

impl EventSender {
    /// 通道容量（条）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.producer.buffer().capacity()
    }

    /// 还能写入多少条（不保证在读取后仍然成立：音频线程在并发消费）。
    #[must_use]
    pub fn free_slots(&self) -> usize {
        self.producer.slots()
    }

    /// 批量发布事件，返回**实际写入**的条数。
    pub fn publish(&mut self, events: &[EngineEvent]) -> usize {
        self.bulk_push_calls = self.bulk_push_calls.saturating_add(1);
        let (written, _remainder) = self.producer.push_partial_slice(events);
        let pushed = written.len();
        self.events_pushed = self.events_pushed.saturating_add(pushed as u64);
        pushed
    }

    /// 累计调用批量写 API 的次数（结构性判据用）。
    #[must_use]
    pub const fn bulk_push_calls(&self) -> u64 {
        self.bulk_push_calls
    }

    /// 累计成功写入的事件条数。
    #[must_use]
    pub const fn events_pushed(&self) -> u64 {
        self.events_pushed
    }
}

/// 事件通道的消费端（音频线程）。
#[derive(Debug)]
pub struct EventReceiver {
    consumer: Consumer<EngineEvent>,
    bulk_pop_calls: u64,
    events_drained: u64,
}

impl EventReceiver {
    /// 通道容量（条）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.consumer.buffer().capacity()
    }

    /// 当前可读条数。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.consumer.slots()
    }

    /// 批量取出并逐个交给 `f`，返回取出的条数。
    pub fn drain_with<F>(&mut self, scratch: &mut [EngineEvent], mut f: F) -> usize
    where
        F: FnMut(EngineEvent),
    {
        if scratch.is_empty() {
            return 0;
        }
        self.bulk_pop_calls = self.bulk_pop_calls.saturating_add(1);
        let (filled, _remainder) = self.consumer.pop_partial_slice(scratch);
        let drained = filled.len();
        for event in filled.iter().copied() {
            f(event);
        }
        self.events_drained = self.events_drained.saturating_add(drained as u64);
        drained
    }

    /// 批量取出到 `scratch` 前台，返回取出的条数（不做任何处理）。
    pub fn drain_into(&mut self, scratch: &mut [EngineEvent]) -> usize {
        self.drain_with(scratch, |_| {})
    }

    /// 累计调用批量读 API 的次数（结构性判据用）。
    #[must_use]
    pub const fn bulk_pop_calls(&self) -> u64 {
        self.bulk_pop_calls
    }

    /// 累计取出的事件条数。
    #[must_use]
    pub const fn events_drained(&self) -> u64 {
        self.events_drained
    }
}

/// 建立一个事件通道。
#[must_use]
pub fn event_channel(capacity: usize) -> (EventSender, EventReceiver) {
    let (producer, consumer) = RingBuffer::<EngineEvent>::new(capacity.max(1));
    (
        EventSender {
            producer,
            bulk_push_calls: 0,
            events_pushed: 0,
        },
        EventReceiver {
            consumer,
            bulk_pop_calls: 0,
            events_drained: 0,
        },
    )
}
