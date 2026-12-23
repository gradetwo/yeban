//! `yeban_midi_input_probe` 的实现：把**物理 MIDI 输入**接成一条 MCP 工具

use serde_json::{Map, Value, json};

use crate::domain::error::Fault;

/// `seconds` 的缺省值（与工具文档一致）。
pub const PROBE_DEFAULT_SECONDS: f64 = 3.0;

/// `seconds` 的上限：超过它一律 `INVALID_PARAMETER_RANGE`（⛔ 不静默截断）。
pub const PROBE_MAX_SECONDS: f64 = 60.0;

/// `firstEvents` 最多回传几条（`events` 仍是收到的**总数**）。
pub const PROBE_FIRST_EVENTS: usize = 8;

/// 环容量（与 `yeban-midi-io` 的缺省一致；消费侧持续排空）。
pub const PROBE_EVENT_CAPACITY: usize = 1024;

/// 解析后的探针请求。
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeRequest {
    /// 端口选择：`None` = 未给（只有**恰好一个**端口时才合法）。
    pub port: Option<String>,
    /// 收取窗口（秒，已校验 `0 < seconds <= PROBE_MAX_SECONDS`）。
    pub seconds: f64,
}

/// 探针的产物（只读；`apply` 原样回传，一位都不改）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeReport {
    /// ⚠ **私有**字段：本 crate 之外**构造不出** `ProbeReport`（⛔ 不能自己编一份载荷）。
    data: Value,
}

impl ProbeReport {
    /// 由**纯读数**组装载荷（**唯一**的构造入口）。
    #[must_use]
    pub fn from_reading(reading: &ProbeReading) -> Self {
        Self {
            data: probe_payload(reading),
        }
    }

    /// 工具结果的 JSON 载荷（`dryRun` 预览与真调用**共用**这一个函数）。
    #[must_use]
    pub fn data(&self) -> Value {
        self.data.clone()
    }
}

/// 结构化不可用（⛔ 不 panic、⛔ 不假装成功）。
fn unavailable(message: String, data: Value) -> Fault {
    Fault::conflict(message, data)
}

/// 解析实参（**纯函数**：⛔ 不碰硬件、⛔ 不读时钟）。
pub fn parse_arguments(arguments: &Map<String, Value>) -> Result<ProbeRequest, Fault> {
    let port = match arguments.get("port") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err(Fault::invalid_param(
                    "`port` 不得是空串: 空串会匹配**任意**端口名, 属于歧义而不是\"随便挑一个\""
                        .to_owned(),
                    json!({
                        "reason": "midiInputEmptyPortName",
                        "field": "port",
                        "hint": "给十进制端口下标 (例如 \"0\") 或端口名的非空子串",
                    }),
                ));
            }
            Some(trimmed.to_owned())
        }
        Some(other) => {
            return Err(Fault::invalid_param(
                format!("`port` 必须是字符串 (十进制下标或端口名子串), 实际收到 {other}"),
                json!({ "reason": "midiInputPortTypeMismatch", "field": "port" }),
            ));
        }
    };
    let seconds = match arguments.get("seconds") {
        None | Some(Value::Null) => PROBE_DEFAULT_SECONDS,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(other) => {
            return Err(Fault::invalid_param(
                format!("`seconds` 必须是数字, 实际收到 {other}"),
                json!({ "reason": "midiInputSecondsTypeMismatch", "field": "seconds" }),
            ));
        }
    };
    if !seconds.is_finite() || seconds <= 0.0 || seconds > PROBE_MAX_SECONDS {
        return Err(Fault::invalid_param(
            format!("`seconds` 必须在 (0, {PROBE_MAX_SECONDS}] 秒内, 实际收到 {seconds}"),
            json!({
                "reason": "midiInputSecondsOutOfRange",
                "field": "seconds",
                "minExclusive": 0.0,
                "maxInclusive": PROBE_MAX_SECONDS,
                "default": PROBE_DEFAULT_SECONDS,
            }),
        ));
    }
    Ok(ProbeRequest { port, seconds })
}

/// `unsupportedMessages` 的**口径文案**（单一事实源：载荷与判据都读它）。
pub const UNSUPPORTED_MESSAGES_CALIBER: &str = "unsupported_messages: 会话连接之后到本工具读它的那一刻, 回调内核登记的不承载消息条数 (系统专用/可变长/长度不符 ⇒ 不静默丢弃)";

/// `droppedEvents` 的**口径文案**（单一事实源：载荷与判据都读它）。
pub const DROPPED_EVENTS_CALIBER: &str = "droppedEvents: 单位 = 事件条数; 累计量 (读它不消费); 窗口 = 从建环那一刻到本工具读它的那一刻 (即采集窗口结束时的值) —— 环满丢弃的事件条数, 与 droppedByProbe (本工具为限制回传条数而没放进 firstEvents 的条数) 不是一回事";

/// `jitter` 的单位口径文案（单一事实源）。
pub const JITTER_CALIBER: &str = "interArrivalUs";

/// 一个 MIDI 输入端口的**纯数据**形状（⛔ 不含 `yeban_midi_io` 类型）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortEntry {
    /// `midir` 端口列表里的下标。
    pub index: usize,
    /// 端口名。
    pub name: String,
}

/// 一条 MIDI 事件的**纯数据**形状（⛔ 不含 `yeban_midi_io::MidiEvent`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeEvent {
    /// `midir` 的原始时间戳（微秒）。
    pub timestamp_us: u64,
    /// 状态字节。
    pub status: u8,
    /// 第一个数据字节。
    pub data1: u8,
    /// 第二个数据字节。
    pub data2: u8,
}

/// 抖动读数的**纯数据**形状（⛔ 不含 `yeban_midi_io::JitterReading`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JitterNumbers {
    /// 样本量（条）。
    pub n: usize,
    /// 中位偏差（微秒）。
    pub p50: u64,
    /// 99 分位偏差（微秒）。
    pub p99: u64,
    /// 最大偏差（微秒）。
    pub max: u64,
}

/// 一次探针的**纯读数**：全部字段都是"**已经量到的数**"。
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeReading {
    /// 被选中的端口下标。
    pub port_index: usize,
    /// 被选中的端口名。
    pub port_name: String,
    /// 枚举到的全部端口（顺序 = 枚举顺序）。
    pub ports: Vec<PortEntry>,
    /// 收取窗口（秒）。
    pub seconds: f64,
    /// 收到的事件**总数**（⛔ 不是 `firstEvents` 的长度）。
    pub events: u64,
    /// 回传的前几条事件（最多 [`PROBE_FIRST_EVENTS`] 条）。
    pub first_events: Vec<ProbeEvent>,
    /// 因超出回传上限而**只计数不回传**的条数。
    pub dropped_by_probe: u64,
    /// 相邻到达间隔的分位数读数。
    pub jitter: JitterNumbers,
    /// ⭐ 回调内核登记的**不承载消息条数**（与生产端**同一个**共享计数）。
    pub unsupported_messages: u64,
    /// ⭐ **环满丢弃**的事件条数（与生产端**同一个**共享计数，⭐ 读它不消费）。
    pub dropped_events: u64,
}

/// **纯函数**：把一次探针的读数组装成工具载荷。
#[must_use]
pub fn probe_payload(reading: &ProbeReading) -> Value {
    json!({
        "port": { "index": reading.port_index, "name": reading.port_name },
        "ports": reading
            .ports
            .iter()
            .map(|port| json!({ "index": port.index, "name": port.name }))
            .collect::<Vec<_>>(),
        "seconds": reading.seconds,
        "events": reading.events,
        "firstEvents": reading
            .first_events
            .iter()
            .map(|event| {
                json!({
                    "timestamp_us": event.timestamp_us,
                    "status": event.status,
                    "data1": event.data1,
                    "data2": event.data2,
                })
            })
            .collect::<Vec<_>>(),
        "droppedByProbe": reading.dropped_by_probe,
        "jitter": {
            "n": reading.jitter.n,
            "p50": reading.jitter.p50,
            "p99": reading.jitter.p99,
            "max": reading.jitter.max,
            "caliber": JITTER_CALIBER,
        },
        "unsupportedMessages": reading.unsupported_messages,
        "unsupportedMessagesCaliber": UNSUPPORTED_MESSAGES_CALIBER,
        "droppedEvents": reading.dropped_events,
        "droppedEventsCaliber": DROPPED_EVENTS_CALIBER,
        "readOnly": true,
    })
}

/// 端口选择（**只用枚举结果**，⛔ 不打开端口 ⇒ 纯函数，可判据）。
#[cfg(feature = "midi-input")]
fn resolve_port_index(
    ports: &[yeban_midi_io::MidiPortInfo],
    requested: Option<&str>,
) -> Result<usize, Fault> {
    let candidates = || {
        Value::Array(
            ports
                .iter()
                .map(|port| json!({ "index": port.index, "name": port.name }))
                .collect(),
        )
    };
    let Some(requested) = requested else {
        if ports.len() == 1 {
            return Ok(ports[0].index);
        }
        return Err(Fault::invalid_param(
            format!(
                "枚举到 {} 个 MIDI 输入端口 ⇒ 必须用 `port` 点名 (下标或名字子串)",
                ports.len()
            ),
            json!({
                "reason": "midiInputPortRequired",
                "field": "port",
                "ports": candidates(),
            }),
        ));
    };
    if requested
        .chars()
        .all(|character| character.is_ascii_digit())
    {
        if let Ok(index) = requested.parse::<usize>()
            && ports.iter().any(|port| port.index == index)
        {
            return Ok(index);
        }
        return Err(Fault::invalid_param(
            format!("没有下标为 `{requested}` 的 MIDI 输入端口"),
            json!({
                "reason": "midiInputNoSuchPortIndex",
                "field": "port",
                "requested": requested,
                "ports": candidates(),
            }),
        ));
    }
    let needle = requested.to_lowercase();
    let matched: Vec<&yeban_midi_io::MidiPortInfo> = ports
        .iter()
        .filter(|port| port.name.to_lowercase().contains(&needle))
        .collect();
    match matched.as_slice() {
        [only] => Ok(only.index),
        [] => Err(Fault::invalid_param(
            format!("没有端口名含 `{requested}` 的 MIDI 输入端口"),
            json!({
                "reason": "midiInputUnknownPort",
                "field": "port",
                "requested": requested,
                "ports": candidates(),
            }),
        )),
        many => Err(Fault::invalid_param(
            format!(
                "`{requested}` 匹配到 {} 个 MIDI 输入端口 ⇒ 换一个更长的子串或给下标",
                many.len()
            ),
            json!({
                "reason": "midiInputAmbiguousPort",
                "field": "port",
                "requested": requested,
                "candidates": many
                    .iter()
                    .map(|port| json!({ "index": port.index, "name": port.name }))
                    .collect::<Vec<_>>(),
            }),
        )),
    }
}

/// **未启用 `midi-input` 的构建**：结构化不可用（工具仍在注册表里）。
#[cfg(not(feature = "midi-input"))]
pub fn plan(_request: &ProbeRequest) -> Result<ProbeReport, Fault> {
    Err(unavailable(
        "本构建未启用 `midi-input` feature ⇒ 没有物理 MIDI 输入后端（yeban-app 默认档已含；独立 yeban-mcp 默认档不含，自行构建请加 `--features midi-input`）".to_owned(),
        json!({
            "reason": "midiInputFeatureDisabled",
            "errorKind": "buildFeatureRequired",
            "feature": "midi-input",
            "hint": "以 `--features midi-input` 构建（yeban-app 默认档已含；独立 yeban-mcp 默认档不含，见 ADR-0006 D5）",
            "port": Value::Null,
        }),
    ))
}

/// **启用 `midi-input`**：枚举 → 选端口 → 打开 → 收一段窗口。
#[cfg(feature = "midi-input")]
pub fn plan(request: &ProbeRequest) -> Result<ProbeReport, Fault> {
    let ports = yeban_midi_io::enumerate_input_ports().map_err(|error| {
        unavailable(
            format!("MIDI 宿主不可用: {error}"),
            json!({ "reason": "midiInputHostUnavailable", "port": Value::Null }),
        )
    })?;
    if ports.is_empty() {
        return Err(unavailable(
            "无可用 MIDI 输入端口 (枚举到 0 个)".to_owned(),
            json!({ "reason": "midiInputNoPorts", "ports": [] }),
        ));
    }
    let index = resolve_port_index(&ports, request.port.as_deref())?;
    let resolved = ports
        .iter()
        .find(|port| port.index == index)
        .expect("resolve_port_index 只返回枚举里的下标");
    let mut session =
        yeban_midi_io::open_input(index, 0, PROBE_EVENT_CAPACITY).map_err(|error| {
            unavailable(
                format!("连接 MIDI 输入端口 `{}` 失败: {error}", resolved.name),
                json!({
                    "reason": "midiInputConnectFailed",
                    "port": { "index": resolved.index, "name": resolved.name },
                }),
            )
        })?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(request.seconds);
    let mut events: Vec<yeban_midi_io::MidiEvent> = Vec::new();
    let mut timestamps_us: Vec<u64> = Vec::new();
    while std::time::Instant::now() < deadline {
        let mut drained_any = false;
        while let Some(event) = session.pop() {
            drained_any = true;
            timestamps_us.push(event.timestamp_us);
            if events.len() < PROBE_FIRST_EVENTS {
                events.push(event);
            }
        }
        if !drained_any {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    let total = timestamps_us.len();
    let dropped_by_probe = total.saturating_sub(events.len());
    let deltas: Vec<u64> = timestamps_us
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]))
        .collect();
    let jitter = yeban_midi_io::jitter_reading(&deltas);
    Ok(ProbeReport::from_reading(&ProbeReading {
        port_index: resolved.index,
        port_name: resolved.name.clone(),
        ports: ports
            .iter()
            .map(|port| PortEntry {
                index: port.index,
                name: port.name.clone(),
            })
            .collect(),
        seconds: request.seconds,
        events: total as u64,
        first_events: events
            .iter()
            .map(|event| ProbeEvent {
                timestamp_us: event.timestamp_us,
                status: event.status,
                data1: event.data1,
                data2: event.data2,
            })
            .collect(),
        dropped_by_probe: dropped_by_probe as u64,
        jitter: JitterNumbers {
            n: jitter.n,
            p50: jitter.p50,
            p99: jitter.p99,
            max: jitter.max,
        },
        unsupported_messages: session.unsupported_messages(),
        dropped_events: session.dropped_events(),
    }))
}
