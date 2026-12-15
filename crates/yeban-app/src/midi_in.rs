//! `--midi-in <端口>`：把**物理 MIDI 输入**接到用户能触发的 CLI 入口 [`ADR-0006`]。

/// ⭐ 本模块**自己的**端口读数类型（⛔ 不把可选依赖的类型暴露到默认档）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    /// 端口序号（`0` 起）。
    pub index: usize,
    /// 端口名。
    pub name: String,
}

/// ⭐ 本模块**自己的**抖动读数类型（⚠ `RSK-22` 临时口径，**待裁**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Jitter {
    /// 样本量。
    pub n: usize,
    /// 中位偏差（Tick）。
    pub p50: u64,
    /// 99 分位偏差（Tick）。
    pub p99: u64,
    /// 最大偏差（Tick）。
    pub max: u64,
}

/// ⭐ 本地序统计量（⭐ 与 `yeban_midi_io::jitter_reading` **同口径**；⭐ `midi-input` 档下
#[must_use]
pub fn jitter_reading(deviations_ticks: &[u64]) -> Jitter {
    if deviations_ticks.is_empty() {
        return Jitter {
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
    Jitter {
        n,
        p50: at(1, 2),
        p99: at(99, 100),
        max: sorted[n - 1],
    }
}

/// ⭐ 微秒**差** → Tick（960 PPQ；按**工程当前速度**换算）。
#[must_use]
pub fn ticks_from_gap_us(gap_us: u64, tempo: &yeban_model::time_math::TempoMap) -> u64 {
    tempo
        .ticks_at_micros(gap_us, yeban_model::PPQ)
        .unwrap_or(u64::MAX)
}

/// ⭐ `--midi-in` 的**默认**采集时长（秒）。
pub const MIDI_IN_DEFAULT_SECONDS: f32 = 3.0;

/// ⭐ 采集时长的上限（秒）—— ⭐ 防止误敲一个巨大的数让命令**永不退出**。
pub const MAX_SECONDS: f32 = 600.0;

/// ⭐ `--midi-in` 的失败面（⭐ 每一种都带**精确**原因，⛔ 不 panic）。
#[derive(Debug, Clone, PartialEq)]
pub enum MidiInError {
    /// ⭐ **本构建未启用 `midi-input` feature**（⭐ 默认档就是这样）。
    FeatureDisabled,
    /// ⭐ 采集时长非法（⭐ 必须 `0 < seconds <= MAX_SECONDS`）。
    InvalidSeconds {
        /// 调用方给的值。
        given: f32,
        /// 上限（秒）。
        max: f32,
    },
    /// ⭐ 端口**一个都没匹配上**（⭐ 带可用端口清单）。
    PortNotFound {
        /// 调用方给的取值。
        wanted: String,
        /// 当前**可用**的端口名（⭐ 可能为空 = 无端口）。
        available: Vec<String>,
    },
    /// ⭐ 端口名子串**命中多于一个**（⭐ 带候选清单、⛔ 不猜）。
    AmbiguousPort {
        /// 调用方给的取值。
        wanted: String,
        /// 命中的候选端口名。
        matches: Vec<String>,
    },
    /// ⭐ `midir` 宿主不可用（⭐ 例：⭐ 无声卡环境）。
    HostUnavailable(String),
    /// ⭐ 连接端口失败。
    ConnectFailed {
        /// 目标端口名。
        port: String,
        /// `midir` 的原因。
        detail: String,
    },
}

impl MidiInError {
    /// ⭐ 退出码：⭐ 与 `--open` 失败同一档（[`crate::cli::EXIT_OPEN`] = **3**）。
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        crate::cli::EXIT_OPEN
    }

    /// ⭐ 可用端口清单的渲染（⭐ 空清单也要**说出来**，⛔ 不留空）。
    fn render_available(available: &[String]) -> String {
        if available.is_empty() {
            "（当前**没有任何**可用 MIDI 输入端口）".to_owned()
        } else {
            format!("（可用端口: {}）", available.join(" | "))
        }
    }
}

impl core::fmt::Display for MidiInError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::FeatureDisabled => write!(
                formatter,
                "本构建未启用 `midi-input` feature ⇒ `--midi-in` 不可用。\
                 重新构建时加上它: `cargo build -p yeban-app --features midi-input`"
            ),
            Self::InvalidSeconds { given, max } => write!(
                formatter,
                "`--midi-in-seconds` 的取值 {given} 非法 (必须 > 0 且 <= {max})"
            ),
            Self::PortNotFound { wanted, available } => write!(
                formatter,
                "没有匹配 `{wanted}` 的 MIDI 输入端口 {}",
                Self::render_available(available)
            ),
            Self::AmbiguousPort { wanted, matches } => write!(
                formatter,
                "`{wanted}` 命中多于一个 MIDI 输入端口 ({} 个候选: {}) —— \
                 请给更长的子串或改用端口序号",
                matches.len(),
                matches.join(" | ")
            ),
            Self::HostUnavailable(reason) => {
                write!(formatter, "MIDI 宿主不可用: {reason}")
            }
            Self::ConnectFailed { port, detail } => {
                write!(formatter, "连接 MIDI 输入端口 `{port}` 失败: {detail}")
            }
        }
    }
}

impl std::error::Error for MidiInError {}

/// ⭐ 一次采集的**报告**（⭐ app 侧打印它）。
#[derive(Debug, Clone, PartialEq)]
pub struct MidiInReport {
    /// ⭐ 会话起点（⭐ **显式**记录，⛔ 不是回调到达时刻）。
    pub origin_us: u64,
    /// ⭐ 实际采集时长（秒）。
    pub seconds: f32,
    /// ⭐ 收到的**完整事件**条数。
    pub events: u64,
    /// ⭐ 前几条事件的 `(timestamp_us, status, data1, data2)`。
    pub first_events: Vec<(u64, u8, u8, u8)>,
    /// ⭐ **不承载**的消息条数（⭐ 单位 = **条**，⛔ 不是字节）：⭐ 系统专用（`F0`…`F7`）／
    pub unsupported: u64,
    /// ⭐ **被丢弃的事件条数**（⭐ 单位 = **事件条数**，⛔ 不是字节、⛔ 不是"半条"）：⭐ 环满时
    pub dropped_events: u64,
    /// ⭐ **临时**抖动读数（⭐ `RSK-22` 口径**待裁**）；⭐ 样本不足时为 `None`。
    pub jitter: Option<Jitter>,
}

/// ⭐ 一次采集的**全部原始消息** ＋ 真读数（⭐ 音符配对与引擎调度的输入）。
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedMessages {
    /// ⭐ 会话起点（微秒）—— tick 换算的零点参照。
    pub origin_us: u64,
    /// ⭐ 实际采集时长（秒）。
    pub seconds: f32,
    /// ⭐ **全部**承载的消息 `(timestamp_us, status, data1, data2)`（按到达顺序）。
    pub messages: Vec<(u64, u8, u8, u8)>,
    /// ⭐ **不承载**的条数（⭐ 真读数：生产者计数、接收侧读同一个共享原子）。
    pub unsupported: u64,
    /// ⭐ **被丢弃的事件条数**（⭐ 真读数：发送侧在环满时计数、接收侧读**同一个**共享原子）。
    pub dropped_events: u64,
}

impl CapturedMessages {
    /// ⭐ 装配成给人看的报告（⭐ **唯一**装配点是 [`build_report`]）。
    #[must_use]
    pub fn report(&self) -> MidiInReport {
        let timestamps_us: Vec<u64> = self.messages.iter().map(|row| row.0).collect();
        build_report(
            self.origin_us,
            self.seconds,
            u64::try_from(self.messages.len()).unwrap_or(u64::MAX),
            self.messages
                .iter()
                .take(MidiInReport::FIRST_EVENTS)
                .copied()
                .collect(),
            self.unsupported,
            self.dropped_events,
            &timestamps_us,
        )
    }
}

impl MidiInReport {
    /// ⭐ 打印前几条事件的条数上限。
    pub const FIRST_EVENTS: usize = 8;

    /// ⭐ 单行摘要（⭐ 供 `lines.push`）。
    #[must_use]
    pub fn summary(&self) -> String {
        let jitter = match self.jitter {
            Some(reading) => format!(
                "jitter(n={} p50={} p99={} max={}) 单位=Tick 口径=临时待裁",
                reading.n, reading.p50, reading.p99, reading.max
            ),
            None => "jitter(n=0 样本不足)".to_owned(),
        };
        let head = self
            .first_events
            .iter()
            .map(|(t, s, d1, d2)| format!("[{t} {s:#04X} {d1} {d2}]"))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "midi-in: port_origin_us={} seconds={} events={} unsupported={} dropped-events={} \
             (口径: unsupported / dropped-events 都是**累计条数**; dropped-events = 环满丢弃的\
             **事件**数, 从建环累计到**采集结束时那一次读**) {jitter} first={head} \
             负载=CLI 单进程采集(⛔ 无并发重活)",
            self.origin_us, self.seconds, self.events, self.unsupported, self.dropped_events
        )
    }
}

/// ⭐ **装配报告**（⭐ 纯函数：⭐ [`capture`] 与判据**共用**它）。
#[must_use]
pub fn build_report(
    origin_us: u64,
    seconds: f32,
    events: u64,
    first_events: Vec<(u64, u8, u8, u8)>,
    unsupported: u64,
    dropped_events: u64,
    timestamps_us: &[u64],
) -> MidiInReport {
    MidiInReport {
        origin_us,
        seconds,
        events,
        first_events,
        unsupported,
        dropped_events,
        jitter: Some(inter_onset_jitter_ticks(timestamps_us, origin_us)),
    }
}

/// ⭐ 校验采集时长（⭐ 纯函数）。
fn validate_seconds(seconds: f32) -> Result<f32, MidiInError> {
    if seconds.is_finite() && seconds > 0.0 && seconds <= MAX_SECONDS {
        Ok(seconds)
    } else {
        Err(MidiInError::InvalidSeconds {
            given: seconds,
            max: MAX_SECONDS,
        })
    }
}

/// ⭐ **端口匹配规则**（⭐ 纯函数 ⇒ 无声卡也能判；⭐ 规则见模块文档）。
pub fn resolve_port(ports: &[PortInfo], wanted: &str) -> Result<usize, MidiInError> {
    let available = || {
        ports
            .iter()
            .map(|port| port.name.clone())
            .collect::<Vec<_>>()
    };
    let trimmed = wanted.trim();
    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
        if let Some(index) = trimmed
            .parse::<usize>()
            .ok()
            .filter(|index| ports.iter().any(|port| port.index == *index))
        {
            return Ok(index);
        }
        return Err(MidiInError::PortNotFound {
            wanted: wanted.to_owned(),
            available: available(),
        });
    }
    let matches: Vec<usize> = ports
        .iter()
        .filter(|port| port.name.contains(trimmed))
        .map(|port| port.index)
        .collect();
    match matches.as_slice() {
        [] => Err(MidiInError::PortNotFound {
            wanted: wanted.to_owned(),
            available: available(),
        }),
        [only] => Ok(*only),
        many => Err(MidiInError::AmbiguousPort {
            wanted: wanted.to_owned(),
            matches: many
                .iter()
                .filter_map(|index| ports.iter().find(|port| port.index == *index))
                .map(|port| port.name.clone())
                .collect(),
        }),
    }
}

/// ⭐ **`midi-input` 关**：⭐ 立刻给出结构化错误（⭐ 因此**默认档**也有证据）。
#[cfg(not(feature = "midi-input"))]
pub fn capture_messages(wanted: &str, seconds: f32) -> Result<CapturedMessages, MidiInError> {
    let _ = wanted;
    validate_seconds(seconds)?;
    Err(MidiInError::FeatureDisabled)
}

/// ⭐ **`midi-input` 关**：⭐ 立刻给出结构化错误（⭐ 因此**默认档**也有证据）。
#[cfg(not(feature = "midi-input"))]
pub fn capture(wanted: &str, seconds: f32) -> Result<MidiInReport, MidiInError> {
    let _ = wanted;
    validate_seconds(seconds)?;
    Err(MidiInError::FeatureDisabled)
}

/// ⭐ **`midi-input` 开**：⭐ 打开端口、采集 `seconds` 秒、**到点必然返回**。
#[cfg(feature = "midi-input")]
pub fn capture_messages(wanted: &str, seconds: f32) -> Result<CapturedMessages, MidiInError> {
    let seconds = validate_seconds(seconds)?;
    let origin_us = 0_u64;
    let mut session = open_session(wanted, origin_us)?;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f32(seconds);
    let mut events: u64 = 0;
    let mut first_events: Vec<(u64, u8, u8, u8)> = Vec::new();
    let mut timestamps_us: Vec<u64> = Vec::new();
    let mut messages: Vec<(u64, u8, u8, u8)> = Vec::new();
    while std::time::Instant::now() < deadline {
        while let Some(event) = session.pop() {
            events = events.saturating_add(1);
            let row = (event.timestamp_us, event.status, event.data1, event.data2);
            if first_events.len() < MidiInReport::FIRST_EVENTS {
                first_events.push(row);
            }
            timestamps_us.push(event.timestamp_us);
            messages.push(row);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    let dropped_events = session.receiver().dropped_events();

    let unsupported = session.receiver().unsupported_messages();

    let _ = (events, first_events);
    Ok(CapturedMessages {
        origin_us,
        seconds,
        messages,
        unsupported,
        dropped_events,
    })
}

/// ⭐ **`midi-input` 开**：⭐ 打开端口、采集 `seconds` 秒、**到点必然返回**（⭐ 报告形态）。
#[cfg(feature = "midi-input")]
pub fn capture(wanted: &str, seconds: f32) -> Result<MidiInReport, MidiInError> {
    let captured = capture_messages(wanted, seconds)?;
    Ok(captured.report())
}

/// ⭐ 控制侧一个 tick 的长度（毫秒）—— 与 [`capture_messages`] 的采集循环**同一个**节拍。
pub const LIVE_TICK_MS: u64 = 2;

/// ⭐ 实时车道的**容量**（⭐ 单位 = 事件条数）。
pub const LIVE_LANE_CAPACITY: usize = 4096;

/// ⭐ **已配对音符的车道**容量（⭐ 单位 = **音符条数**，⛔ 不是原始事件）。
pub const LIVE_NOTE_LANE_CAPACITY: usize = 512;

/// ⭐ **已配对音符的车道**：会话线程（配对）⇒ UI 线程（提交）之间的 `Send` 中转。
#[derive(Clone, Debug, Default)]
pub struct NoteLane {
    /// 还没提交的音符。
    pending: std::sync::Arc<std::sync::Mutex<Vec<crate::midi_notes::CapturedNote>>>,
    /// ⭐ **收不下**的条数（⭐ 累计读数，⛔ 不静默丢 —— 与 `LivePumpReport::refused` 同纪律）。
    refused: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl NoteLane {
    /// ⭐ 空车道（⛔ 不启动任何线程）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// ⭐ 会话线程**发布**一条已配对的音符：返回**真的收下**的条数（0 或 1）。
    pub fn push(&self, note: crate::midi_notes::CapturedNote) -> usize {
        let Ok(mut pending) = self.pending.lock() else {
            self.refused
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return 0;
        };
        if pending.len() >= LIVE_NOTE_LANE_CAPACITY {
            self.refused
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return 0;
        }
        pending.push(note);
        1
    }

    /// ⭐ UI 线程**取走一条**（⭐ 一次一条 ⇒ "一条音符 = 一次提交"；⛔ 不整批取）。
    #[must_use]
    pub fn pop(&self) -> Option<crate::midi_notes::CapturedNote> {
        self.pending.lock().ok()?.pop()
    }

    /// ⭐ 当前积压条数（⭐ 读数：限流必须**看得见**，否则"限流"就是静默丢弃的伪装）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.lock().map_or(0, |pending| pending.len())
    }

    /// ⭐ 收不下的累计条数（⭐ 读数）。
    #[must_use]
    pub fn refused(&self) -> u64 {
        self.refused.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// ⭐ **实时车道**：会话线程（生产）⇒ UI 线程（发布）之间的 `Send` 中转。
#[derive(Clone, Debug, Default)]
pub struct LiveLane {
    /// 还没交给引擎的事件（⭐ `Vec` 的分配发生在**控制侧**线程上）。
    pending: std::sync::Arc<std::sync::Mutex<Vec<yeban_engine::ring::EngineEvent>>>,
}

impl LiveLane {
    /// ⭐ 空车道（⛔ 不启动任何线程）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// ⭐ 会话线程**发布**（＝ `pump_once` 的 `publish` 闭包）：返回**真的收下**的条数。
    pub fn push(&self, batch: &[yeban_engine::ring::EngineEvent]) -> usize {
        let mut pending = ok_or_return!(self.pending.lock(), 0);
        let room = LIVE_LANE_CAPACITY.saturating_sub(pending.len());
        let accepted = room.min(batch.len());
        pending.extend_from_slice(&batch[..accepted]);
        accepted
    }

    /// ⭐ 把一批**插回队首**（⭐ UI 线程被引擎环拒时用：顺序不许乱、事件不许丢）。
    pub fn push_front(&self, batch: &[yeban_engine::ring::EngineEvent]) {
        let mut pending = ok_or_return!(self.pending.lock());
        let room = LIVE_LANE_CAPACITY.saturating_sub(pending.len());
        let keep = room.min(batch.len());
        pending.splice(0..0, batch[..keep].iter().copied());
        debug_assert_eq!(
            keep,
            batch.len(),
            "放回车道的条数必须装得下（容量远大于一个子批）"
        );
    }

    /// ⭐ 当前积压条数（⭐ 读数）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.lock().map_or(0, |pending| pending.len())
    }

    /// ⭐ UI 线程**取走**全部积压（⭐ 移动，⛔ 不克隆）。
    #[must_use]
    pub fn take(&self) -> Vec<yeban_engine::ring::EngineEvent> {
        self.pending
            .lock()
            .map_or_else(|_| Vec::new(), |mut pending| std::mem::take(&mut *pending))
    }
}

/// ⭐ **一次会话的 tick**：把**此刻**积压的事件泵进 `publish`（至多
#[cfg(feature = "midi-input")]
#[must_use]
pub fn monitor_session<S, P, F>(
    source: &mut S,
    track: yeban_model::EntityId,
    seconds: f32,
    mut publish: P,
    mut bypass: F,
) -> (CapturedMessages, crate::midi_live::LivePumpReport)
where
    S: crate::midi_live::LiveEventSource,
    P: FnMut(&[yeban_engine::ring::EngineEvent]) -> usize,
    F: FnMut(u64, u8, u8, u8),
{
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f32(seconds);
    let mut rows: Vec<(u64, u8, u8, u8)> = Vec::new();
    let mut total = crate::midi_live::LivePumpReport::default();
    // MPE 三轴状态跨批保留（T-FIX-2019890）：会话内持有，不每批清零。
    let mut mpe = crate::midi_live::MpePumpState::default();
    {
        let mut recording = RecordingSource {
            inner: &mut *source,
            rows: &mut rows,
            bypass: &mut bypass,
        };
        while std::time::Instant::now() < deadline {
            let step =
                crate::midi_live::pump_once_with(&mut recording, track, &mut mpe, &mut publish);
            total.merge(&step);
            std::thread::sleep(std::time::Duration::from_millis(LIVE_TICK_MS));
        }
        let step = crate::midi_live::pump_once_with(&mut recording, track, &mut mpe, &mut publish);
        total.merge(&step);
    }
    let captured = CapturedMessages {
        origin_us: 0,
        seconds,
        messages: rows,
        unsupported: source.unsupported_messages(),
        dropped_events: source.dropped_events(),
    };
    (captured, total)
}

/// ⭐ **`midi-input` 开**：打开端口 ⇒ [`monitor_session`]（到达即泵进 [`LiveLane`]）⇒
#[cfg(feature = "midi-input")]
pub fn monitor_messages_into<S>(
    wanted: &str,
    seconds: f32,
    track: yeban_model::EntityId,
    lane: &LiveLane,
    note_lane: &NoteLane,
    mut consume: S,
) -> Result<(CapturedMessages, Vec<String>), MidiInError>
where
    S: FnMut(u64, u8, u8, u8) -> Option<crate::midi_notes::CapturedNote>,
{
    let seconds = validate_seconds(seconds)?;
    let mut session = open_session(wanted, 0)?;
    let (captured, report) = monitor_session(
        session.receiver(),
        track,
        seconds,
        |batch| lane.push(batch),
        |timestamp_us, status, data1, data2| {
            if let Some(note) = consume(timestamp_us, status, data1, data2) {
                note_lane.push(note);
            }
        },
    );
    Ok((captured, live_receipt_fields(&report)))
}

/// ⭐ **`midi-input` 关**：⭐ 立刻给出结构化错误（⭐ 与 [`capture_messages`] 同一条：默认档
#[cfg(not(feature = "midi-input"))]
pub fn monitor_messages_into<S>(
    wanted: &str,
    seconds: f32,
    _track: yeban_model::EntityId,
    _lane: &LiveLane,
    _note_lane: &NoteLane,
    _consume: S,
) -> Result<(CapturedMessages, Vec<String>), MidiInError>
where
    S: FnMut(u64, u8, u8, u8) -> Option<crate::midi_notes::CapturedNote>,
{
    let captured = capture_messages(wanted, seconds)?;
    Ok((captured, Vec::new()))
}

/// ⭐ 回执里的实时字段（⭐ 紧凑 `key=value`：回执是空格分隔的 ⇒ ⛔ 值里不许有空格）。
#[cfg(feature = "midi-input")]
#[must_use]
pub fn live_receipt_fields(report: &crate::midi_live::LivePumpReport) -> Vec<String> {
    vec![
        format!("live-drained={}", report.drained),
        format!("live-note-ons={}", report.note_ons),
        format!("live-note-offs={}", report.note_offs),
        format!("live-ignored={}", report.ignored),
        format!("live-published={}/{}", report.published, report.mapped()),
        format!("live-publishes={}", report.publishes),
        format!("live-refused={}", report.refused),
    ]
}

/// ⭐ 记录型事件源：**一次弹出、两处消费**（⭐ 谱面要原始行、引擎要映射后的事件）。
#[cfg(feature = "midi-input")]
struct RecordingSource<'a, S, F> {
    /// 真源（⭐ 产品上是 `MidiInputSession::receiver()`）。
    inner: &'a mut S,
    /// 弹出的原始行（⭐ 与 `CapturedMessages::messages` 同口径）。
    rows: &'a mut Vec<(u64, u8, u8, u8)>,
    /// ⭐ **旁路消费者**：每弹出一条原始消息就喂它一次（⭐ 产品的音符配对挂在这里）。
    bypass: &'a mut F,
}

#[cfg(feature = "midi-input")]
impl<S, F> crate::midi_live::LiveEventSource for RecordingSource<'_, S, F>
where
    S: crate::midi_live::LiveEventSource,
    F: FnMut(u64, u8, u8, u8),
{
    fn pop(&mut self) -> Option<crate::midi_live::MidiEvent> {
        let event = self.inner.pop()?;
        let row = (event.timestamp_us, event.status, event.data1, event.data2);
        self.rows.push(row);
        (self.bypass)(row.0, row.1, row.2, row.3);
        Some(event)
    }

    fn dropped_events(&self) -> u64 {
        self.inner.dropped_events()
    }

    fn unsupported_messages(&self) -> u64 {
        self.inner.unsupported_messages()
    }
}

/// ⭐ **端口装配**（⭐ 唯一一处）：枚举 ⇒ 匹配（[`resolve_port`]）⇒ 连接。
#[cfg(feature = "midi-input")]
fn open_session(
    wanted: &str,
    origin_us: u64,
) -> Result<yeban_midi_io::MidiInputSession, MidiInError> {
    let crate_ports = yeban_midi_io::enumerate_input_ports()
        .map_err(|error| MidiInError::HostUnavailable(error.to_string()))?;
    let ports: Vec<PortInfo> = crate_ports
        .iter()
        .map(|port| PortInfo {
            index: port.index,
            name: port.name.clone(),
        })
        .collect();
    let index = resolve_port(&ports, wanted)?;
    let port_name = ports
        .iter()
        .find(|port| port.index == index)
        .map_or_else(|| format!("#{index}"), |port| port.name.clone());
    yeban_midi_io::open_input(index, origin_us, yeban_midi_io::DEFAULT_EVENT_CAPACITY).map_err(
        |error| MidiInError::ConnectFailed {
            port: port_name,
            detail: error.to_string(),
        },
    )
}

/// ⭐ 抖动读数的**名义网格速度**（BPM）：只作 Tick 单位的换算约定（见
const JITTER_NOMINAL_BPM: f64 = 60.0;

/// ⭐ **临时**抖动口径（⭐ `RSK-22` **待裁**）：⭐ 以**相邻事件间隔的中位数**为名义网格，
#[must_use]
pub fn inter_onset_jitter_ticks(timestamps_us: &[u64], _origin_us: u64) -> Jitter {
    let deltas: Vec<u64> = timestamps_us
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]))
        .collect();
    if deltas.len() < 2 {
        return jitter_reading(&[]);
    }
    let mut sorted = deltas.clone();
    sorted.sort_unstable();
    let median = sorted[sorted.len() / 2];
    let deviations: Vec<u64> = deltas
        .iter()
        .map(|delta| {
            let gap_us = delta.abs_diff(median);
            ticks_from_gap_us(
                gap_us,
                &yeban_model::time_math::TempoMap::constant(JITTER_NOMINAL_BPM),
            )
        })
        .collect();
    jitter_reading(&deviations)
}
