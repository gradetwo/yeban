//! 领域失败 → 契约错误码的**唯一**映射层 [MCP-TOOL-001..010, ADR-0001 D25]。
//!
//! ## 两种失败，两条出口（这条边界是承重的）
//!
//! | 失败类别 | 载体 | 为什么 |
//! | :--- | :--- | :--- |
//! | **领域失败**（工程锁被占、片段不存在……） | `ToolResponse{status:"error", error:{code}}` | `code` 必须落在 `schemas/mcp-tools.schema.json` 的闭合 enum 里 |
//! | **实现级状况**（本平台没有 OS 建议锁……） | JSON-RPC 错误对象 `-32005` 等 | `NOT_IMPLEMENTED` **不在**契约 enum 里，也不该在：它不是领域失败 |
//!
//! [`Fault`] 把这两类分开表示，[`Fault::into_result`] 是唯一的出海口。
//! 想在 `ToolResponse.error.code` 里塞一个契约外的字符串，必须**先改这个文件**。
//!
//! ## 为什么不用 `_ =>` 兜底
//!
//! [`code_for_model`] 对 [`ModelError`] 做**穷举**匹配（没有 `_` 分支）。
//! `yeban-model` 新增一个错误变体时，这里会**编译失败**而不是悄悄落进某个兜底码 ——
//! 兜底正是让"13 个领域错误码没有家"那类缺口长期潜伏的机制。

use std::io;

use serde_json::{Map, Value};

use yeban_model::ModelError;

use crate::jsonrpc::ErrorObject;
use crate::tools::{ErrorCode, ToolResponse};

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
    ///
    /// # Errors
    ///
    /// [`Fault::Impl`] 一定返回 `Err`。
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
///
/// 分组理由（每组的成员共享同一个"用户可理解"的处置）：
///
/// - 数值/音域越界 → `OUT_OF_RANGE`；
/// - 索引越界（宏 / 设备插槽 / 参数下标） → `INDEX_OUT_OF_BOUNDS`；
/// - 身份不存在 → `TRACK_NOT_FOUND` / `CLIP_NOT_FOUND` / `ENTITY_NOT_FOUND`；
/// - 载荷与文档状态不一致、键值不匹配、重复身份 → `CONFLICT`；
/// - 参数形状不合法（哈希/ULID/非有限值/采样率集合） → `INVALID_PARAMETER_RANGE`。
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
        | ModelError::ProbabilityOutOfRange { .. }
        | ModelError::RatchetOutOfRange { .. }
        | ModelError::MicroTimingOutOfRange { .. }
        // 手动相位对齐第一层：轨延时与片段 offset 越界，与 `micro_timing` 同组。
        | ModelError::TrackDelayOutOfRange { .. }
        | ModelError::ClipOffsetOutOfRange { .. }
        | ModelError::ClipFadeOutOfRange { .. }
        | ModelError::ClipFadeOnMidiPlacement { .. }
        | ModelError::AudioClipStretchOutOfRange { .. }
        | ModelError::AudioClipPitchOutOfRange { .. }
        // T-FIX-636：MIDI 摆放带音频素材内起点 —— 与 `ClipFadeOnMidiPlacement`
        // 同一条纪律（音频专属字段落到 MIDI 上 ⇒ "量/形状不合法"，OUT_OF_RANGE 组）。
        | ModelError::ClipSourceStartOnMidiPlacement { .. }
        // B8 轨级调律偏移越界：与轨延时同组（同是音轨级标量）。
        | ModelError::TrackTuneOutOfRange { .. }
        | ModelError::ZeroDuration
        | ModelError::BpmOutOfRange { .. }
        | ModelError::TimeSignatureNumeratorOutOfRange { .. }
        | ModelError::TimeSignatureDenominatorUnsupported { .. }
        | ModelError::KeySignatureSharpsFlatsOutOfRange { .. }
        | ModelError::PanOutOfRange { .. }
        | ModelError::GainOutOfRange { .. }
        // 逐件链声相、增益与组数上限：与声相同组（同是"量越界"）。
        | ModelError::LaneChainPanOutOfRange { .. }
        | ModelError::LaneChainGainOutOfRange { .. }
        | ModelError::LaneChainCountOutOfRange { .. }
        | ModelError::MacroValueOutOfRange { .. }
        | ModelError::MacroDepthOutOfRange { .. }
        // 弯音曲线的 `cents` 是**音高偏移的量**（±1 八度）⇒ 与音域越界同组。
        // 形状错误（tick 不升序）不是"量越界"而是"载荷形状不合法"
        // ⇒ 落在下面的 INVALID_PARAMETER_RANGE 组（见 `ADR-0012`）。
        // ⚠ `#311b`：`PitchBendFirstTickNotZero` 随 D4 的 2026-10-25 裁决**已删除**
        //（首点可以任意 `tick ≥ 0`）⇒ 本 match 少一支，且**没有** `_` 兜底。
        | ModelError::PitchBendCentsOutOfRange { .. }
        // 循环展开超过内存安全上限：请求的副本量越界（T-FIX-2007400）。
        | ModelError::LoopExpansionTooLarge { .. } => ErrorCode::OutOfRange,
        ModelError::NoteNotFound { .. }
        | ModelError::ClipPlacementNotFound { .. }
        | ModelError::TakeGroupOrphan { .. }
        | ModelError::RoutingEdgeNotFound { .. }
        | ModelError::RoutingNodeNotFound { .. }
        | ModelError::AutomationPointNotFound { .. }
        | ModelError::SectionNotFound { .. }
        | ModelError::SceneNotFound { .. }
        | ModelError::CommitNotFound { .. }
        | ModelError::BranchNotFound { .. } => ErrorCode::EntityNotFound,
        // 路由环有专门契约码；folder 父链环复用 `CYCLE_DETECTED`。
        ModelError::RoutingCycle { .. } => ErrorCode::RoutingCycleDetected,
        ModelError::FolderCycle { .. } => ErrorCode::CycleDetected,
        ModelError::SampleRateUnsupported { .. }
        | ModelError::BlockSizeUnsupported { .. }
        | ModelError::InvalidHash { .. }
        | ModelError::InvalidEntityId { .. }
        | ModelError::NonFiniteValue { .. }
        | ModelError::PluginBindingKindMismatch { .. }
        | ModelError::PitchBendTicksNotAscending { .. }
        // 歌词轨线（2026-11-10）：空行文本 / 起始 tick 不升序 / tick 换算失败 ——
        // 与 `PitchBendTicksNotAscending` 同款"载荷形状不合法"，不是"量越界"。
        | ModelError::LyricTextEmpty { .. }
        | ModelError::LyricStartNotAscending { .. }
        | ModelError::LyricTimeConversionFailed { .. }
        // 逐件处理线期 2：逐件链的键组为空 / 未升序 / 组序未定 / 链内设备
        // 带延迟 —— 都是"载荷形状不合法"（设备延迟与 `PluginBindingKindMismatch`
        // 同款"器件放错了位置"），不是"量越界"。
        | ModelError::LaneChainKeysEmpty { .. }
        | ModelError::LaneChainKeysNotAscending { .. }
        | ModelError::LaneChainsNotOrdered
        | ModelError::LaneChainDeviceLatency { .. }
        // 逐件＋侧链期 4：lane 端点挂在非侧链边上 —— 同款"载荷形状不合法"。
        | ModelError::RoutingLaneEndpointsOnNonSidechain { .. }
        // T-FIX-2006279：侧链键源是总线 —— 同款"载荷形状不合法"。
        | ModelError::SidechainSourceIsBus { .. }
        // T-FIX-2007609：发送源是总线 —— 同款"载荷形状不合法"。
        | ModelError::SendSourceIsBus { .. }
        // 多 take 线（T-FIX-637）：空组 / 重复候选 / 候选不是音频 / 下标越界 /
        // comp 区间越界或重叠 —— 都是"载荷形状不合法"，同款处置。
        | ModelError::TakeGroupEmpty { .. }
        | ModelError::TakeGroupDuplicateTake { .. }
        | ModelError::TakeGroupTakeNotAudio { .. }
        | ModelError::TakeGroupActiveMismatch { .. }
        | ModelError::TakeIndexOutOfRange { .. }
        | ModelError::CompRegionOutOfRange { .. }
        | ModelError::CompRegionOverlap { .. }
        | ModelError::TempoMapZeroTick { .. } => ErrorCode::InvalidParameterRange,
        ModelError::SchemaVersionTooNew { .. }
        | ModelError::SchemaVersionTooOld { .. }
        | ModelError::ReaderTooOld { .. }
        | ModelError::DuplicateEntityId { .. }
        | ModelError::EntityKeyMismatch { .. }
        | ModelError::AssetKeyMismatch { .. }
        | ModelError::AutomationLaneTargetMismatch { .. }
        | ModelError::MasterBusKindMismatch { .. }
        | ModelError::OpStateMismatch { .. }
        // T-FIX-2005088（冻结 S2）：目标音轨已冻结 —— 载荷与当前状态冲突，
        // 与同组的 `OpStateMismatch` 同类处置。
        | ModelError::FrozenTrack { .. }
        | ModelError::AutomationTargetNotApplicable { .. }
        // ADR-0001 D27 新增的两个"仍被引用"错误: 语义是"资源当前处于冲突状态,
        // 先解引用再移除" —— 与同组的 OpStateMismatch 属于同一类处置, 因此同样映射到 CONFLICT。
        // (这条 match **刻意穷举、没有 `_` 兜底**: `Op`/`ModelError` 一扩张就必须在这里做一次显式决定,
        //  否则编译不过 —— 本次 D27 就是这样被强制发现的。)
        | ModelError::ClipInUse { .. }
        // T-FIX-2003634：合并的旧摆放/新摆放与文档现值不一致，或不相邻、
        // 或含非 plain MIDI —— 属于“资源当前处于冲突状态”，先修正选区再合并。
        | ModelError::MergePlacementsInvalid { .. }
        // 逐件处理线期 2：同一个键被两个逐件链组重复认领 —— "键值不匹配 /
        // 重复认领"，与本组的键值不一致同类处置。
        | ModelError::LaneChainKeyOverlap { .. }
        // 多 take 线：带组删除 / 组与循环共存 —— 资源当前处于冲突状态。
        | ModelError::TakeGroupBlocksRemoval { .. }
        | ModelError::TakeGroupOnLoopingPlacement { .. }
        | ModelError::RoutingNodeInUse { .. }
        // Session 槽位指向别的轨上的摆放：资源存在但归属冲突。
        | ModelError::SceneSlotTrackMismatch { .. }
        | ModelError::AudioClipTransformOnLoopingPlacement { .. } => ErrorCode::Conflict,
    }
}

/// [`ModelError`] → [`Fault`]（领域失败）。
#[must_use]
pub fn from_model(context: &str, error: &ModelError) -> Fault {
    // `ZeroDuration` 是"时值非零"这一语义约束，不是普通的数值越界。
    // 若走通用分支：`{error}` 是模型层英文片段（"...duration must be non-zero"），
    // 与中文 `context` 拼出中英混杂 message；data 里又没有 min/max，recovery 的
    // `expected_for("OUT_OF_RANGE")` 会退化成 `{min:null,max:null}` 且不点名字段。
    // 这里在"模型错误 → MCP 错误信封"的映射层一次性补齐：语言一致的 message、
    // field/received 定位、明确下界 min=1。`enrich_tool_value` 用 `entry().or_insert`
    // 合并，故 data 里已有的 expected/field 不会被通用逻辑覆盖。
    // `ZeroDuration` 唯一关联的载荷字段就是 durationTicks，故字段名在此固定。
    if matches!(error, ModelError::ZeroDuration) {
        return Fault::domain_with_data(
            code_for_model(error),
            format!("{context}: 时值（durationTicks）必须至少为 1 tick，不能为 0"),
            serde_json::json!({
                "model": format!("{error:?}"),
                "field": "durationTicks",
                "received": 0,
                "min": 1,
                "expected": { "min": 1 },
            }),
        );
    }
    Fault::domain_with_data(
        code_for_model(error),
        format!("{context}: {error}"),
        serde_json::json!({ "model": format!("{error:?}") }),
    )
}

/// `std::io::Error` → 契约错误码。
///
/// | 条件 | 码 | 判据 |
/// | :--- | :--- | :--- |
/// | `StorageFull` / `QuotaExceeded` / `ENOSPC` | `DISK_FULL` | `disk_full_kinds_map_to_disk_full`（用合成 `io::Error` 钉住，真填满磁盘做不到） |
/// | `NotFound` | `FILE_NOT_FOUND` | `open_missing_file_is_file_not_found` |
/// | 其它（含 `PermissionDenied` / `ReadOnlyFilesystem`） | `IO_ERROR` | `save_into_a_read_only_directory_fails_with_io_error_and_keeps_the_original` |
///
/// `ENOSPC` 在 Linux 与 macOS 上都是 `28`，因此这条兜底是跨平台的；
/// 主判据仍然是 `ErrorKind`（`io_error_more` 自 Rust 1.83 起稳定）。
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_errors_never_escape_the_contract_enum() {
        // 每个 ModelError 变体都必须映射到**契约 enum 之内**的码。
        let samples: Vec<ModelError> = vec![
            ModelError::ZeroDuration,
            ModelError::SampleRateUnsupported { value: 7 },
            ModelError::TrackNotFound {
                id: yeban_model::EntityId::default(),
            },
            ModelError::ClipNotFound {
                id: yeban_model::EntityId::default(),
            },
            ModelError::MacroIndexOutOfRange { index: 3, len: 1 },
            ModelError::PitchOutOfRange { value: 200 },
            ModelError::NoteChannelOutOfRange { channel: 16 },
            ModelError::NonFiniteValue {
                field: "bpm",
                value: f64::NAN,
            },
            ModelError::OpStateMismatch { op: "AddNote" },
            ModelError::ReaderTooOld {
                required: 9,
                actual: 1,
            },
            // `#311a`（`ADR-0012`）的弯音曲线形状错误：值越界 → `OUT_OF_RANGE`，
            // 形状不合法 → `INVALID_PARAMETER_RANGE`。两条都必须在**契约 enum 之内**。
            // ⚠ `#311b`：`PitchBendFirstTickNotZero` 已随 D4 撤掉 ⇒ 样本里**没有**它。
            ModelError::PitchBendCentsOutOfRange {
                value: 1201,
                tick: 0,
            },
            ModelError::PitchBendTicksNotAscending {
                previous: 240,
                tick: 120,
            },
            // 歌词轨线（2026-11-10）的三个形状错误：与 `PitchBendTicksNotAscending`
            // 同组 —— 空行文本 / 起始 tick 不升序 / tick 换算失败都是"载荷形状不合法"。
            ModelError::LyricTextEmpty { start_tick: 0 },
            ModelError::LyricStartNotAscending {
                previous: 100,
                start_tick: 100,
            },
            ModelError::LyricTimeConversionFailed { tick: 0 },
        ];
        for error in &samples {
            let code = code_for_model(error);
            assert!(
                code.is_schema_contract(),
                "{error:?} 映射到了契约外的码 {code}"
            );
        }
        // 两组的**具体**码也钉住（`is_schema_contract` 只查"在枚举内"，不查分到哪一组）。
        assert_eq!(
            code_for_model(&ModelError::PitchBendCentsOutOfRange {
                value: 1201,
                tick: 0
            }),
            ErrorCode::OutOfRange
        );
        assert_eq!(
            code_for_model(&ModelError::NoteChannelOutOfRange { channel: 16 }),
            ErrorCode::OutOfRange
        );
        assert_eq!(
            code_for_model(&ModelError::PitchBendTicksNotAscending {
                previous: 2,
                tick: 2
            }),
            ErrorCode::InvalidParameterRange
        );
        assert_eq!(
            code_for_model(&ModelError::LyricTextEmpty { start_tick: 0 }),
            ErrorCode::InvalidParameterRange
        );
        assert_eq!(
            code_for_model(&ModelError::LyricStartNotAscending {
                previous: 100,
                start_tick: 100
            }),
            ErrorCode::InvalidParameterRange
        );
        assert_eq!(
            code_for_model(&ModelError::LyricTimeConversionFailed { tick: 0 }),
            ErrorCode::InvalidParameterRange
        );
    }

    #[test]
    fn disk_full_kinds_map_to_disk_full() {
        let full = io::Error::from(io::ErrorKind::StorageFull);
        assert_eq!(code_for_io(&full), ErrorCode::DiskFull);
        let quota = io::Error::from(io::ErrorKind::QuotaExceeded);
        assert_eq!(code_for_io(&quota), ErrorCode::DiskFull);
        // 原始 ENOSPC(28): Linux 与 macOS 同号, 因此这条兜底跨平台。
        let enospc = io::Error::from_raw_os_error(28);
        assert_eq!(code_for_io(&enospc), ErrorCode::DiskFull);
        let missing = io::Error::from(io::ErrorKind::NotFound);
        assert_eq!(code_for_io(&missing), ErrorCode::FileNotFound);
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(code_for_io(&denied), ErrorCode::IoError);
    }

    #[test]
    fn implementation_faults_never_produce_a_tool_response() {
        // 现实中的例子: 本平台没有可用的 OS 建议锁 (`lock_fault`)。这里只用机制本身。
        let fault = not_wired("yeban_open_project", "ARCH-SEC-001", "x", Map::new());
        assert!(fault.domain_code().is_none());
        assert!(fault.to_tool_response().is_none());
        let error = fault.into_result().expect_err("必须走 JSON-RPC 出口");
        assert_eq!(error.code, crate::jsonrpc::NOT_IMPLEMENTED);
        assert_eq!(error.data.expect("data")["code"], "NOT_IMPLEMENTED");
    }

    #[test]
    fn domain_faults_are_in_band_and_carry_the_code() {
        let fault = Fault::domain(ErrorCode::NoActiveProject, "没有活跃工程");
        assert_eq!(fault.domain_code(), Some(ErrorCode::NoActiveProject));
        let value = fault.into_result().expect("领域失败是带内成功响应");
        assert_eq!(value["status"], "error");
        assert_eq!(value["error"]["code"], "NO_ACTIVE_PROJECT");
    }
}
