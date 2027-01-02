//! 领域失败 → 契约错误码的**唯一**映射层 [MCP-TOOL-001..010, ADR-0001 D25]。

use std::io;

use serde_json::{Map, Value};

use yeban_model::ModelError;
use yeban_model::ids::bounded_echo;

use crate::jsonrpc::ErrorObject;
use crate::tools::{ErrorCode, ToolResponse};

/// 错误回显里调用方字符串列表最多列出的条数（T-FIX-2020737）：
/// 超出只报总数，不随输入线性放大回执。
pub(crate) const MAX_ECHO_LIST_ITEMS: usize = 16;

/// 调用方字符串列表的有界回显（JSON 形态）：前
/// [`MAX_ECHO_LIST_ITEMS`] 条，每条经 [`bounded_echo`] 截断。
/// 调用方须另行披露总数（`<field>Total` / `<field>Truncated`）。
pub(crate) fn bounded_echo_items(items: &[&str]) -> Vec<String> {
    items
        .iter()
        .take(MAX_ECHO_LIST_ITEMS)
        .map(|item| bounded_echo(item))
        .collect()
}

/// 调用方字符串列表的有界回显（文案形态）：与
/// [`bounded_echo_items`] 同一截断，超出条数在文案里明说。
pub(crate) fn bounded_echo_text(items: &[&str]) -> String {
    let shown = bounded_echo_items(items).join(", ");
    let hidden = items.len().saturating_sub(MAX_ECHO_LIST_ITEMS);
    if hidden == 0 {
        shown
    } else {
        format!("{shown}, …(+{hidden} more, {} total)", items.len())
    }
}

/// 畸形 JSON 值的有界回显（T-FIX-2020747）：截断逻辑只用
/// [`bounded_echo`] 一份（T-FIX-2020538），此处只做 JSON 形状适配——
/// 短输入保持原样 JSON 文本（含字符串转义，既有文案不变），超长字符串
/// 披露其原始字符数，超长数组/对象披露其 JSON 文本长度。
pub(crate) fn bounded_value_echo(raw: &Value) -> String {
    match raw.as_str() {
        Some(text) => {
            let echoed = bounded_echo(text);
            if echoed == text {
                raw.to_string()
            } else {
                format!("\"{echoed}\"")
            }
        }
        None => bounded_echo(&raw.to_string()),
    }
}

/// 畸形 JSON 值的有界回显（JSON 形态，T-FIX-2021086）：错误 `data`
/// 里的 `value` 回显用——短输入原样保留（类型不变），超长字符串/
/// 嵌套值收成 [`bounded_echo`] 截断文本，不随输入线性放大回执。
pub(crate) fn bounded_echo_value(raw: &Value) -> Value {
    match raw.as_str() {
        Some(text) => Value::String(bounded_echo(text)),
        None => {
            let text = raw.to_string();
            let echoed = bounded_echo(&text);
            if echoed == text {
                raw.clone()
            } else {
                Value::String(echoed)
            }
        }
    }
}

/// 领域层失败的两种出口。
#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// **领域失败**：走 `ToolResponse{status:"error"}`，`code` 来自契约 enum。
    Domain {
        /// 契约错误码。
        code: ErrorCode,
        /// 人话信息。
        message: String,
        /// 结构化补充。
        data: Option<Value>,
    },
    /// **实现级状况**：走 JSON-RPC 错误对象，绝不伪造成 `ToolResponse`。
    Impl {
        /// 已经组装好的 JSON-RPC 错误对象。
        error: ErrorObject,
    },
}

impl Fault {
    /// 领域失败。
    #[must_use]
    pub fn domain(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Domain {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// 领域失败 + 结构化补充。
    #[must_use]
    pub fn domain_with_data(code: ErrorCode, message: impl Into<String>, data: Value) -> Self {
        Self::Domain {
            code,
            message: message.into(),
            data: Some(data),
        }
    }

    pub(crate) fn invalid_param(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::InvalidParameterRange, message, data)
    }

    pub(crate) fn io_error(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::IoError, message, data)
    }

    pub(crate) fn conflict(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::Conflict, message, data)
    }

    pub(crate) fn render_failed(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::RenderFailed, message, data)
    }

    /// 用户取消的渲染（T-FIX-2016184）：与渲染失败区分开，调用方按取消终局
    /// 处理（零提交、旧文件未改动），而不是按失败报错。结构化 `reason` 是
    /// 判据的**唯一**来源，⛔ 不从文案里正则抠。
    pub(crate) fn render_cancelled() -> Self {
        Self::domain_with_data(
            ErrorCode::RenderFailed,
            "渲染已取消",
            serde_json::json!({ "reason": "renderCancelled" }),
        )
    }

    /// 是否为用户取消的渲染（与渲染失败区分；分轨导出据此走取消终局）。
    #[must_use]
    pub fn is_render_cancelled(&self) -> bool {
        match self {
            Self::Domain {
                data: Some(data), ..
            } => data.get("reason").and_then(Value::as_str) == Some("renderCancelled"),
            _ => false,
        }
    }

    pub(crate) fn entity_not_found(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::EntityNotFound, message, data)
    }

    pub(crate) fn out_of_range(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::OutOfRange, message, data)
    }

    pub(crate) fn track_not_found(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::TrackNotFound, message, data)
    }

    pub(crate) fn index_out_of_bounds(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::IndexOutOfBounds, message, data)
    }

    pub(crate) fn clip_not_found(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::ClipNotFound, message, data)
    }

    pub(crate) fn busy(message: impl Into<String>, data: Value) -> Self {
        Self::domain_with_data(ErrorCode::Busy, message, data)
    }

    pub(crate) fn invalid_param_msg(message: impl Into<String>) -> Self {
        Self::domain(ErrorCode::InvalidParameterRange, message)
    }

    pub(crate) fn io_msg(message: impl Into<String>) -> Self {
        Self::domain(ErrorCode::IoError, message)
    }

    pub(crate) fn clip_not_found_msg(message: impl Into<String>) -> Self {
        Self::domain(ErrorCode::ClipNotFound, message)
    }

    /// 片段**存在**但内容种类不对（T-FIX-2020339 / ISS-MY8IT3NJ-F83FD0）：
    /// 与「片段不存在」严格区分——报 `INVALID_PARAMETER_RANGE` + 结构化
    /// `reason`（`clipNotMidi` / `clipNotAudio`），`hint` 必须写明可用的
    /// 替代手段，`nextStep.action` 同文，恢复层不得再生成「确认目标 id」
    /// 式误导步骤（id 本身没错）。
    fn clip_kind_mismatch(
        reason: &'static str,
        clip_id: String,
        message: impl Into<String>,
        hint: &'static str,
    ) -> Self {
        Self::invalid_param(
            message,
            serde_json::json!({
                "reason": reason,
                "clipId": clip_id,
                "hint": hint,
                "nextStep": { "action": hint },
                "stateChanged": false,
            }),
        )
    }

    /// 目标片段存在但不是 MIDI 片段（没有音符集合可操作）。
    pub(crate) fn clip_not_midi(
        clip_id: String,
        message: impl Into<String>,
        hint: &'static str,
    ) -> Self {
        Self::clip_kind_mismatch("clipNotMidi", clip_id, message, hint)
    }

    /// 目标片段存在但不是音频片段（没有 gain / 混音附加参数可改）。
    pub(crate) fn clip_not_audio(
        clip_id: String,
        message: impl Into<String>,
        hint: &'static str,
    ) -> Self {
        Self::clip_kind_mismatch("clipNotAudio", clip_id, message, hint)
    }

    pub(crate) fn conflict_msg(message: impl Into<String>) -> Self {
        Self::domain(ErrorCode::Conflict, message)
    }

    pub(crate) fn entity_not_found_msg(message: impl Into<String>) -> Self {
        Self::domain(ErrorCode::EntityNotFound, message)
    }

    pub(crate) fn no_active_project(message: impl Into<String>) -> Self {
        Self::domain(ErrorCode::NoActiveProject, message)
    }

    pub(crate) fn track_not_found_msg(message: impl Into<String>) -> Self {
        Self::domain(ErrorCode::TrackNotFound, message)
    }

    /// 实现级状况。
    #[must_use]
    pub const fn implementation(error: ErrorObject) -> Self {
        Self::Impl { error }
    }

    /// 领域错误码（实现级状况为 `None`）。
    #[must_use]
    pub const fn domain_code(&self) -> Option<ErrorCode> {
        match self {
            Self::Domain { code, .. } => Some(*code),
            Self::Impl { .. } => None,
        }
    }

    /// 唯一的出海口：领域失败变成 `Ok(ToolResponse)`，实现级状况变成 `Err(ErrorObject)`。
    pub fn into_result(self) -> Result<Value, ErrorObject> {
        match self {
            Self::Domain {
                code,
                message,
                data,
            } => {
                let response = match data {
                    Some(data) => ToolResponse::Failure {
                        code,
                        message,
                        data: Some(data),
                    },
                    None => ToolResponse::failure(code, message),
                };
                Ok(response.to_value())
            }
            Self::Impl { error } => Err(error),
        }
    }

    /// 契约形状的 `ToolResponse` 错误值（实现级状况返回 `None`）。
    #[must_use]
    pub fn to_tool_response(&self) -> Option<Value> {
        match self {
            Self::Domain { .. } => self.clone().into_result().ok(),
            Self::Impl { .. } => None,
        }
    }
}

/// 实现级状况 + 结构化 `data` 的简写。
#[must_use]
pub fn not_wired(tool: &str, spec_id: &str, detail: &str, data: Map<String, Value>) -> Fault {
    let mut payload = data;
    payload.insert(
        "code".to_owned(),
        Value::from(ErrorCode::NotImplemented.as_str()),
    );
    payload.insert("tool".to_owned(), Value::from(tool));
    payload.insert("specId".to_owned(), Value::from(spec_id));
    payload.insert("detail".to_owned(), Value::from(detail));
    Fault::implementation(
        ErrorObject::new(
            crate::jsonrpc::NOT_IMPLEMENTED,
            format!("工具 `{tool}` 的这一半尚未接线"),
        )
        .with_data(Value::Object(payload)),
    )
}

/// [`ModelError`] → 契约错误码（**穷举**，没有兜底分支）。
#[must_use]
pub fn code_for_model(error: &ModelError) -> ErrorCode {
    match error {
        ModelError::TrackNotFound { .. } => ErrorCode::TrackNotFound,
        ModelError::ClipNotFound { .. } | ModelError::ClipContentKindMismatch { .. } => {
            ErrorCode::ClipNotFound
        }
        ModelError::MacroIndexOutOfRange { .. }
        | ModelError::DeviceSlotOutOfRange { .. }
        | ModelError::ParamIndexOutOfRange { .. } => ErrorCode::IndexOutOfBounds,
        ModelError::PitchOutOfRange { .. }
        | ModelError::VelocityOutOfRange { .. }
        | ModelError::NoteChannelOutOfRange { .. }
        | ModelError::MidiProgramOutOfRange { .. }
        | ModelError::ProbabilityOutOfRange { .. }
        | ModelError::RatchetOutOfRange { .. }
        | ModelError::MicroTimingOutOfRange { .. }
        | ModelError::TrackDelayOutOfRange { .. }
        | ModelError::ClipOffsetOutOfRange { .. }
        | ModelError::ClipFadeOutOfRange { .. }
        | ModelError::ClipFadeOnMidiPlacement { .. }
        | ModelError::AudioClipStretchOutOfRange { .. }
        | ModelError::AudioClipPitchOutOfRange { .. }
        | ModelError::ClipSourceStartOnMidiPlacement { .. }
        | ModelError::TrackTuneOutOfRange { .. }
        | ModelError::NoteDetuneOutOfRange { .. }
        | ModelError::CountInBarsOutOfRange { .. }
        | ModelError::ZeroDuration
        | ModelError::BpmOutOfRange { .. }
        | ModelError::TimeSignatureNumeratorOutOfRange { .. }
        | ModelError::TimeSignatureDenominatorUnsupported { .. }
        | ModelError::KeySignatureSharpsFlatsOutOfRange { .. }
        | ModelError::PanOutOfRange { .. }
        | ModelError::GainOutOfRange { .. }
        | ModelError::LaneChainPanOutOfRange { .. }
        | ModelError::LaneChainGainOutOfRange { .. }
        | ModelError::LaneChainCountOutOfRange { .. }
        | ModelError::MacroValueOutOfRange { .. }
        | ModelError::MacroDepthOutOfRange { .. }
        | ModelError::PitchBendCentsOutOfRange { .. }
        | ModelError::LoopExpansionTooLarge { .. }
        | ModelError::NoteProjectionTooLarge { .. } => ErrorCode::OutOfRange,
        ModelError::NoteNotFound { .. }
        | ModelError::ClipPlacementNotFound { .. }
        | ModelError::TakeGroupOrphan { .. }
        | ModelError::RoutingEdgeNotFound { .. }
        | ModelError::RoutingNodeNotFound { .. }
        | ModelError::AutomationPointNotFound { .. }
        | ModelError::PitchBendPointNotFound { .. }
        | ModelError::SectionNotFound { .. }
        | ModelError::SceneNotFound { .. }
        | ModelError::CommitNotFound { .. }
        | ModelError::BranchNotFound { .. } => ErrorCode::EntityNotFound,
        ModelError::RoutingCycle { .. } => ErrorCode::RoutingCycleDetected,
        ModelError::FolderCycle { .. } => ErrorCode::CycleDetected,
        ModelError::FolderParentKindInvalid { .. } => ErrorCode::InvalidParameterRange,
        ModelError::SampleRateUnsupported { .. }
        | ModelError::BlockSizeUnsupported { .. }
        | ModelError::InvalidHash { .. }
        | ModelError::InvalidEntityId { .. }
        | ModelError::NonFiniteValue { .. }
        | ModelError::PluginBindingKindMismatch { .. }
        | ModelError::PitchBendTicksNotAscending { .. }
        | ModelError::LyricTextEmpty { .. }
        | ModelError::LyricStartNotAscending { .. }
        | ModelError::LyricTimeConversionFailed { .. }
        | ModelError::LaneChainKeysEmpty { .. }
        | ModelError::LaneChainKeysNotAscending { .. }
        | ModelError::LaneChainsNotOrdered
        | ModelError::LaneChainDeviceLatency { .. }
        | ModelError::RoutingLaneEndpointsOnNonSidechain { .. }
        | ModelError::SidechainSourceIsBus { .. }
        | ModelError::SidechainDestinationIsMaster { .. }
        | ModelError::SidechainSelfLoop { .. }
        | ModelError::SendSourceIsBus { .. }
        | ModelError::RoutingEdgeKindMismatch { .. }
        | ModelError::RoutingEdgePhantomEndpoint { .. }
        | ModelError::TakeGroupEmpty { .. }
        | ModelError::TakeGroupDuplicateTake { .. }
        | ModelError::TakeGroupTakeNotAudio { .. }
        | ModelError::TakeGroupActiveMismatch { .. }
        | ModelError::TakeIndexOutOfRange { .. }
        | ModelError::CompRegionOutOfRange { .. }
        | ModelError::CompRegionOverlap { .. }
        | ModelError::DeviceLatencyOutOfRange { .. }
        | ModelError::TimelineTickOutOfRange { .. }
        | ModelError::ClipLoopOutOfRange { .. }
        | ModelError::NoteTextTooLong { .. }
        | ModelError::InvalidDisplayName { .. }
        | ModelError::TempoMapZeroTick { .. } => ErrorCode::InvalidParameterRange,
        ModelError::SchemaVersionTooNew { .. }
        | ModelError::SchemaVersionTooOld { .. }
        | ModelError::ReaderTooOld { .. }
        | ModelError::DuplicateEntityId { .. }
        | ModelError::EntityKeyMismatch { .. }
        | ModelError::AssetKeyMismatch { .. }
        | ModelError::AutomationLaneTargetMismatch { .. }
        | ModelError::MasterBusKindMismatch { .. }
        | ModelError::MasterBusAlreadyPresent { .. }
        | ModelError::OpStateMismatch { .. }
        | ModelError::FrozenTrack { .. }
        | ModelError::MasterBusFrozen { .. }
        | ModelError::AutomationTargetNotApplicable { .. }
        | ModelError::ClipInUse { .. }
        | ModelError::MergePlacementsInvalid { .. }
        | ModelError::LaneChainKeyOverlap { .. }
        | ModelError::TakeGroupBlocksRemoval { .. }
        | ModelError::TakeGroupOnLoopingPlacement { .. }
        | ModelError::RoutingNodeInUse { .. }
        | ModelError::RoutingEdgeDuplicate { .. }
        | ModelError::SidechainDestinationAlreadyKeyed { .. }
        | ModelError::SceneSlotTrackMismatch { .. }
        | ModelError::AudioClipTransformOnLoopingPlacement { .. }
        | ModelError::PlaybackMarkerTickOccupied { .. }
        | ModelError::PlaybackMarkerLabelDuplicate { .. }
        | ModelError::PlaybackMarkerLabelTooLong { .. }
        | ModelError::SectionOverlap { .. } => ErrorCode::Conflict,
    }
}

/// [`ModelError`] → [`Fault`]（领域失败）。
#[must_use]
pub fn from_model(context: &str, error: &ModelError) -> Fault {
    if matches!(error, ModelError::ZeroDuration) {
        return Fault::domain_with_data(
            code_for_model(error),
            format!("{context}: 时值（durationTicks）必须至少为 1 tick，不能为 0"),
            serde_json::json!({
                "model": error.to_string(),
                "field": "durationTicks",
                "received": 0,
                "min": 1,
                "expected": { "min": 1 },
            }),
        );
    }
    if let ModelError::SidechainSelfLoop { edge, node } = error {
        let node_id = node.to_canonical_string();
        return Fault::domain_with_data(
            code_for_model(error),
            format!("{context}: {error}"),
            serde_json::json!({
                "model": error.to_string(),
                "reason": "sidechainSelfLoop",
                "edgeId": edge.to_canonical_string(),
                "sourceNode": node_id,
                "destinationNode": node_id,
                "hint": "sidechain 边的 sourceNode 与 destinationNode 不能是同一节点；请改成不同的键源轨与目标轨",
                "stateChanged": false,
            }),
        );
    }
    if let ModelError::RoutingEdgeKindMismatch {
        edge,
        kind,
        source_node,
        source_kind,
        destination_node,
        destination_kind,
    } = error
    {
        let suggested_fix =
            yeban_model::suggested_fix_for_routing_mismatch(*kind, *source_kind, *destination_kind);
        return Fault::domain_with_data(
            code_for_model(error),
            format!("{context}: {error}。建议修复：{suggested_fix}"),
            serde_json::json!({
                "model": error.to_string(),
                "reason": "routingEdgeKindMismatch",
                "edgeId": edge.to_canonical_string(),
                "edgeKind": format!("{kind:?}"),
                "sourceId": source_node.to_canonical_string(),
                "sourceKind": format!("{source_kind:?}"),
                "destinationId": destination_node.to_canonical_string(),
                "destinationKind": format!("{destination_kind:?}"),
                "suggestedFix": suggested_fix,
                "fix": suggested_fix,
                "autoMigrateHint": "可在 yeban_open_project 中传入 migrationDryRun: true 预览迁移计划，或 autoMigrate: true 自动迁移 Aux->Aux 边",
            }),
        );
    }
    // 冻结类拒绝给结构化 reason/trackId（T-FIX-2021346）：主总线不可冻结与
    // 真冻结轨是两种状态，不得混报；`model` 只放人话散文，不漏 Debug 转储。
    if let ModelError::MasterBusFrozen { id } = error {
        return Fault::domain_with_data(
            code_for_model(error),
            format!("{context}: {error}"),
            serde_json::json!({
                "model": error.to_string(),
                "reason": "masterBusCannotBeFrozen",
                "trackId": id.to_canonical_string(),
                "hint": "the master bus is the output and cannot be frozen; freeze a source track instead",
                "stateChanged": false,
            }),
        );
    }
    if let ModelError::FrozenTrack { track_id, op, .. } = error {
        return Fault::domain_with_data(
            code_for_model(error),
            format!("{context}: {error}"),
            serde_json::json!({
                "model": error.to_string(),
                "reason": "trackFrozen",
                "trackId": track_id.to_canonical_string(),
                "op": op,
                "hint": "unfreeze the track first (yeban_unfreeze_track), then retry the edit",
                "stateChanged": false,
            }),
        );
    }
    Fault::domain_with_data(
        code_for_model(error),
        format!("{context}: {error}"),
        serde_json::json!({ "model": error.to_string() }),
    )
}

/// `std::io::Error` → 契约错误码。
#[must_use]
pub fn code_for_io(error: &io::Error) -> ErrorCode {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => ErrorCode::DiskFull,
        io::ErrorKind::NotFound => ErrorCode::FileNotFound,
        _ if error.raw_os_error() == Some(28) => ErrorCode::DiskFull,
        _ => ErrorCode::IoError,
    }
}

/// `std::io::Error` → [`Fault`]（领域失败；`NotFound` 也走 `FILE_NOT_FOUND`）。
#[must_use]
pub fn from_io(context: &str, error: &io::Error) -> Fault {
    Fault::domain_with_data(
        code_for_io(error),
        format!("{context}: {error}"),
        serde_json::json!({ "kind": format!("{:?}", error.kind()), "osError": error.raw_os_error() }),
    )
}
