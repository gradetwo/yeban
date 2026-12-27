//! 三个扩展工具的**零依赖纯逻辑**（`ADR-0001` **D46**：自动化泳道 / 设备与引擎 / 音频导入）。

/// 自动化目标变体（与 `yeban_model::AutomationTarget` 的变体名**逐字相同**）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LaneKind {
    /// `AutomationTarget::TrackVolume`：音轨音量（只按 `trackId` 寻址）。
    TrackVolume,
    /// `AutomationTarget::TrackPan`：音轨声相（只按 `trackId` 寻址）。
    TrackPan,
    /// `AutomationTarget::SendGain`：发送增益（额外需要 `edgeId`）。
    SendGain,
    /// `AutomationTarget::DeviceParam`：设备参数（额外需要 `slotIndex` / `paramIndex`）。
    DeviceParam,
    /// `AutomationTarget::Macro`：宏（额外需要 `macroIndex`）。
    Macro,
    /// `AutomationTarget::MidiCc`：MIDI 控制器（额外需要 `controller`）。
    MidiCc,
}

/// 全部目标变体名，**规范顺序**（与 `AutomationTarget` 的声明顺序一致）。
pub const LANE_NAMES: [&str; 6] = [
    "TrackVolume",
    "TrackPan",
    "SendGain",
    "DeviceParam",
    "Macro",
    "MidiCc",
];

impl LaneKind {
    /// 解析 `lane` 实参；未知名字返回 `None`（调用方负责给出契约错误码，**绝不**回退到默认）。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "TrackVolume" => Some(Self::TrackVolume),
            "TrackPan" => Some(Self::TrackPan),
            "SendGain" => Some(Self::SendGain),
            "DeviceParam" => Some(Self::DeviceParam),
            "Macro" => Some(Self::Macro),
            "MidiCc" => Some(Self::MidiCc),
            _ => None,
        }
    }

    /// 规范名（解析的逆）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TrackVolume => "TrackVolume",
            Self::TrackPan => "TrackPan",
            Self::SendGain => "SendGain",
            Self::DeviceParam => "DeviceParam",
            Self::Macro => "Macro",
            Self::MidiCc => "MidiCc",
        }
    }

    /// 该目标是否**必须**携带 `edgeId`（发送增益寻址的是路由边，不是音轨）。
    #[must_use]
    pub const fn needs_edge_id(self) -> bool {
        matches!(self, Self::SendGain)
    }

    /// 该目标是否**必须**携带 `slotIndex` / `paramIndex`。
    #[must_use]
    pub const fn needs_device_slot(self) -> bool {
        matches!(self, Self::DeviceParam)
    }

    /// 该目标是否**必须**携带 `macroIndex`。
    #[must_use]
    pub const fn needs_macro_index(self) -> bool {
        matches!(self, Self::Macro)
    }

    /// 该目标是否**必须**携带 `controller`。
    #[must_use]
    pub const fn needs_controller(self) -> bool {
        matches!(self, Self::MidiCc)
    }
}

/// 目标的确定性标签（点身份的派生输入；同一目标 ⇒ 同一标签 ⇒ 同一点身份）。
#[must_use]
#[allow(clippy::too_many_arguments)] // 目标分量逐项平铺，与 parse_target 的解析分量一一对应
pub fn target_label(
    kind: LaneKind,
    track_id: &str,
    edge_id: Option<&str>,
    slot_index: u64,
    param_index: u64,
    macro_index: u64,
    controller: u64,
    channel: Option<u64>,
) -> String {
    match kind {
        LaneKind::TrackVolume => track_id.to_string(),
        LaneKind::TrackPan => format!("{track_id}:pan"),
        LaneKind::SendGain => format!("{track_id}->{}", edge_id.unwrap_or("")),
        LaneKind::DeviceParam => format!("{track_id}#{slot_index}:{param_index}"),
        LaneKind::Macro => format!("{track_id}@{macro_index}"),
        // 带通道的 MidiCc 泳道与缺省通道泳道是两条泳道，标签必须区分；
        // 无通道标签逐字不变（点身份派生兼容）。
        LaneKind::MidiCc => match channel {
            Some(channel) => format!("{track_id}#cc{controller}@{channel}"),
            None => format!("{track_id}#cc{controller}"),
        },
    }
}

/// 自动化的**唯一求值入口名**（审计与响应都引用这一个常量，避免两处硬编码漂移）。
pub const AUTOMATION_ENTRY: &str = "automation_value_at";

/// 一个自动化点的确定性标签：`(目标, tick)` ⇒ 同一 tick 重复写入**更新同一个点**。
#[must_use]
pub fn point_label(target_label: &str, tick: u64) -> String {
    format!("automation-point:{target_label}:{tick}")
}

/// `curve` 实参的规范名全集（`yeban_model::CurveType` 的变体，**逐字相同**）。
pub const CURVE_NAMES: [&str; 6] = [
    "Linear",
    "Exponential",
    "Logarithmic",
    "SCurve",
    "Hold",
    "Step",
];

/// `curve` 实参 → 规范名；未知/别名写法返回 `None`。
#[must_use]
pub fn canonical_curve(text: &str) -> Option<&'static str> {
    CURVE_NAMES.iter().copied().find(|name| *name == text)
}

/// 音频导入的来源（**恰好二选一**）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportSource {
    /// 资产**已经在**会话 CAS 池里（`assets/{sha256}`），按哈希引用。
    AssetPool,
    /// 磁盘上的一个文件路径，需要解码并登记进 CAS 池。
    DiskPath,
}

/// 来源选择失败（参数形状不合法，映射到 `INVALID_PARAMETER_RANGE`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceSelectionError {
    /// `assetHash` 与 `path` 都没给：不知道要导入什么。
    Neither,
    /// 两个都给了：无法判断以哪一份字节为准（把它们当成"互为校验"是**猜**，不是契约）。
    Both,
}

impl SourceSelectionError {
    /// 稳定的机器可读原因名（响应 `data.reason`）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neither => "sourceMissing",
            Self::Both => "sourceAmbiguous",
        }
    }

    /// 人话说明。
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Neither => "`assetHash` 与 `path` 必须**恰好**给一个（两个都没给）",
            Self::Both => "`assetHash` 与 `path` 必须**恰好**给一个（两个都给了）",
        }
    }
}

/// 由两个可选实参**唯一**确定导入来源。
pub fn select_import_source(
    asset_hash: Option<&str>,
    path: Option<&str>,
) -> Result<ImportSource, SourceSelectionError> {
    match (asset_hash, path) {
        (Some(_), None) => Ok(ImportSource::AssetPool),
        (None, Some(_)) => Ok(ImportSource::DiskPath),
        (None, None) => Err(SourceSelectionError::Neither),
        (Some(_), Some(_)) => Err(SourceSelectionError::Both),
    }
}

/// 一个导入片段的确定性标签：`(来源, 名字, 增益)` ⇒ 同一请求 ⇒ 同一片段身份。
#[must_use]
pub fn clip_label(source: &str, name: &str, gain_db: f32) -> String {
    format!("audio-clip:{source}:{name}:{gain_db}")
}

/// 一个音频片段**摆放**的确定性标签：`(片段身份, 音轨身份, 起始 tick)`。
#[must_use]
pub fn placement_label(clip_id: &str, track_id: &str, start_tick: u64) -> String {
    format!("audio-placement:{clip_id}:{track_id}:{start_tick}")
}

/// 音轨身份之外的**可选**寻址分量（`deviceParam` / `macro` 用），默认 0。
#[must_use]
pub fn optional_index(raw: Option<u64>) -> u64 {
    raw.unwrap_or(0)
}

/// 一次自动化编辑请求里"要读哪些 tick"（空数组按"没要求读"处理）。
#[must_use]
pub fn read_ticks(raw: &[u64]) -> Vec<u64> {
    raw.to_vec()
}
