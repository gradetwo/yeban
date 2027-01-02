//! `yeban_*` 意图工具的注册表 [MCP-TOOL-001..010 + `ADR-0001` D45/D46 及后续的九条扩展, ROAD-M4-003]。

//! ### 为什么它们的 `specId` 不是 `MCP-TOOL-011/012`

use std::fmt;

use serde_json::{Map, Value};

use crate::dispatch_timing::ToolCategory;
use crate::security::Scope;

/// 每个工具都必须支持的"只读模拟"参数名。
pub const DRY_RUN_PARAM: &str = "dryRun";

/// 每个工具都必须支持的"幂等重放"参数名。
pub const IDEMPOTENCY_KEY_PARAM: &str = "idempotencyKey";

/// 十个工具（`yeban_propose_section` / `yeban_edit_notes` / `yeban_set_macro` / `yeban_apply_preset` / `yeban_preset_bypass` / `yeban_move_track` / `yeban_auto_align_tracks` / `yeban_generate_drum_pattern` / `yeban_freeze_track` / `yeban_unfreeze_track` / `yeban_import_beats`）
pub const INCLUDE_OPS_PARAM: &str = "includeOps";

/// **成功回执**里的自述键：这次调用属于哪一种提交模型（`ADR-0032` **D1**）。
pub const COMMIT_MODEL_KEY: &str = "commitModel";

/// 工具集规模（规范表格的 10 个 + `ADR-0001` D45/D46 的扩展 + 插件扫描／装载 2 条 + ARA 4 条 + 伶人 SVS 2 条 + 原生预制 4 条 + 整曲总览 1 条 + OTCP 音高校正 3 条 + 移轨 1 条 + 快照对比 1 条 + 自动相位对齐 1 条 + 鼓机生成 1 条 + 异步母带渲染 3 条）。
pub const TOOL_COUNT: usize = 62;

/// **规范表格**里的工具数（`MCP-TOOL-001..010`）。
pub const DOCUMENTED_TOOL_COUNT: usize = 10;

/// 扩展工具数（`MCP-TOOL-EXT-*`）：D45 的撤销入口 2 条 + D46 的三类能力 3 条
pub const EXTENSION_TOOL_COUNT: usize = 52;

/// 扩展工具的规范 ID 前缀。
pub const EXTENSION_SPEC_ID_PREFIX: &str = "MCP-TOOL-EXT-";

/// 扩展工具名，**注册顺序**（D45 的撤销入口在前，D46 的三类能力在后）。
pub const EXTENSION_NAMES: [&str; EXTENSION_TOOL_COUNT] = [
    "yeban_undo",
    "yeban_redo",
    "yeban_edit_automation",
    "yeban_query_engine_state",
    "yeban_import_audio",
    "yeban_export_diagnostics",
    "yeban_export_midi",
    "yeban_export_musicxml",
    "yeban_import_midi",
    "yeban_import_musicxml",
    "yeban_load_sfz",
    "yeban_render_sfz_wav",
    "yeban_record_wav",
    "yeban_midi_input_probe",
    "yeban_list_proposals",
    "yeban_audition_proposal",
    "yeban_launch_scene",
    "yeban_export_stems",
    "yeban_list_instruments",
    "yeban_scan_plugins",
    "yeban_load_plugin",
    "yeban_ara_bind",
    "yeban_ara_query",
    "yeban_ara_render",
    "yeban_ara_unbind",
    "synthesize_singing",
    "svs_job",
    "yeban_list_presets",
    "yeban_apply_preset",
    "yeban_save_preset",
    "yeban_preset_bypass",
    "get_song_overview",
    "yeban_correct_pitch",
    "yeban_correct_pitch_job",
    "yeban_correct_pitch_notes",
    "yeban_move_track",
    "compare_song_snapshots",
    "yeban_auto_align_tracks",
    "yeban_generate_drum_pattern",
    "yeban_export_logic",
    "yeban_export_als",
    "yeban_render_master_start",
    "yeban_render_master_status",
    "yeban_render_master_cancel",
    "yeban_freeze_track",
    "yeban_unfreeze_track",
    "yeban_cleanup_unused_assets",
    "yeban_import_beats",
    "slice_audio",
    "polish_vocal",
    "audio_to_midi",
    "yeban_genre_recipe",
];

/// 规范 ID 前缀。
pub const SPEC_ID_PREFIX: &str = "MCP-TOOL-";

/// stdio 活跃工程的会话作用域说明（T-FIX-1101）。
pub const STDIO_SESSION_SCOPE_NOTE: &str = "stdio 活跃工程每进程独立; 新会话先 yeban_open_project";

/// `yeban_midi_input_probe` 的**构建前提标注**（T-FIX-1980）。
pub const MIDI_INPUT_BUILD_FEATURE_NOTE: &str = "buildFeatureRequired: midi-input —— 未编译该 feature 的构建调用回结构化不可用 (errorKind: buildFeatureRequired), ⛔ 不是硬件冲突；yeban-app 默认档已含，独立 yeban-mcp 默认档不含";

/// 契约里的错误码 [MCP-TOOL-001..010]。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorCode {
    /// `PROJECT_LOCKED`：`.yeban.lock` 已被其他进程独占。
    ProjectLocked,
    /// `FILE_NOT_FOUND`：目标工程文件不存在。
    FileNotFound,
    /// `IO_ERROR`：落盘 / 读盘失败。
    IoError,
    /// `DISK_FULL`：磁盘写满。
    DiskFull,
    /// `NO_ACTIVE_PROJECT`：当前没有活跃工程。
    NoActiveProject,
    /// `INVALID_FIELD_SELECTOR`：稀疏视图的字段选择器非法。
    InvalidFieldSelector,
    /// `STYLE_NOT_FOUND`：风格预设不存在。
    StyleNotFound,
    /// `CYCLE_DETECTED`：声部连接产生环路。
    CycleDetected,
    /// `CLIP_NOT_FOUND`：片段不存在。
    ClipNotFound,
    /// `OUT_OF_RANGE`：音域 / 发声数越界。
    OutOfRange,
    /// `TRACK_NOT_FOUND`：音轨不存在。
    TrackNotFound,
    /// `INDEX_OUT_OF_BOUNDS`：宏索引越界。
    IndexOutOfBounds,
    /// `RENDER_FAILED`：离线渲染失败。
    RenderFailed,
    /// `BUSY`：引擎正忙（已有渲染在跑）。
    Busy,
    /// `PROPOSAL_NOT_FOUND`：提案分支不存在。
    ProposalNotFound,
    /// `CONFLICT`：合并冲突。
    Conflict,
    /// `ROUTING_CYCLE_DETECTED`：schema 里对 `CYCLE_DETECTED` 的另一种写法（同名异形）。
    RoutingCycleDetected,
    /// `ENTITY_NOT_FOUND`：schema 的通用"实体不存在"。
    EntityNotFound,
    /// `INVALID_PARAMETER_RANGE`：schema 的通用"参数越界"。
    InvalidParameterRange,
    /// `PERMISSION_DENIED`：schema 的通用"权限不足"（运行期权限，不是 token/scope）。
    PermissionDenied,
    /// `NOT_IMPLEMENTED`：分发链路已就绪，领域实现尚未接线。
    NotImplemented,
}

impl ErrorCode {
    /// 全部错误码（规范顺序 + schema 独有 + 实现级），共 21 个。
    ///
    /// 另有两个用户可见的实现级码**不在** `ALL` 内（裁决 3979 选项 2，明确排除）：
    /// `INTERNAL_ERROR`（应用内部故障兜底，见 `yeban-app` 的 apply/export/cli 落点）
    /// 与 `IMPLEMENTATION_ERROR`（异步渲染任务失败，见 `domain/render_task.rs`）。
    /// 两者都不是 MCP `ToolResponse.error.code` 契约码，纳入 `ALL` 会连带改动
    /// `SCHEMA_CONTRACT` 与 schema enum，故不纳入；含义 / 触发条件 / 处理建议
    /// 登记在架构文档 §7.2.1 逐码表后的「实现级码」附表。
    pub const ALL: [Self; 21] = [
        Self::ProjectLocked,
        Self::FileNotFound,
        Self::IoError,
        Self::DiskFull,
        Self::NoActiveProject,
        Self::InvalidFieldSelector,
        Self::StyleNotFound,
        Self::CycleDetected,
        Self::ClipNotFound,
        Self::OutOfRange,
        Self::TrackNotFound,
        Self::IndexOutOfBounds,
        Self::RenderFailed,
        Self::Busy,
        Self::ProposalNotFound,
        Self::Conflict,
        Self::RoutingCycleDetected,
        Self::EntityNotFound,
        Self::InvalidParameterRange,
        Self::PermissionDenied,
        Self::NotImplemented,
    ];

    /// `schemas/mcp-tools.schema.json` 的 `ToolResponse.error.code` enum
    pub const SCHEMA_CONTRACT: [Self; 20] = [
        Self::Busy,
        Self::ClipNotFound,
        Self::Conflict,
        Self::CycleDetected,
        Self::DiskFull,
        Self::EntityNotFound,
        Self::FileNotFound,
        Self::IndexOutOfBounds,
        Self::InvalidFieldSelector,
        Self::InvalidParameterRange,
        Self::IoError,
        Self::NoActiveProject,
        Self::OutOfRange,
        Self::PermissionDenied,
        Self::ProjectLocked,
        Self::ProposalNotFound,
        Self::RenderFailed,
        Self::RoutingCycleDetected,
        Self::StyleNotFound,
        Self::TrackNotFound,
    ];

    /// 契约里的 20 个减去规范表格的 16 个 = **4 个 schema 原有码**
    pub const SCHEMA_ONLY: [Self; 4] = [
        Self::RoutingCycleDetected,
        Self::EntityNotFound,
        Self::InvalidParameterRange,
        Self::PermissionDenied,
    ];

    /// 架构 §7.2 表格里的 16 个领域错误码（表格顺序）。
    pub const DOCUMENTED_TOOL_CODES: [Self; 16] = [
        Self::ProjectLocked,
        Self::FileNotFound,
        Self::IoError,
        Self::DiskFull,
        Self::NoActiveProject,
        Self::InvalidFieldSelector,
        Self::StyleNotFound,
        Self::CycleDetected,
        Self::ClipNotFound,
        Self::OutOfRange,
        Self::TrackNotFound,
        Self::IndexOutOfBounds,
        Self::RenderFailed,
        Self::Busy,
        Self::ProposalNotFound,
        Self::Conflict,
    ];

    /// 规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProjectLocked => "PROJECT_LOCKED",
            Self::FileNotFound => "FILE_NOT_FOUND",
            Self::IoError => "IO_ERROR",
            Self::DiskFull => "DISK_FULL",
            Self::NoActiveProject => "NO_ACTIVE_PROJECT",
            Self::InvalidFieldSelector => "INVALID_FIELD_SELECTOR",
            Self::StyleNotFound => "STYLE_NOT_FOUND",
            Self::CycleDetected => "CYCLE_DETECTED",
            Self::ClipNotFound => "CLIP_NOT_FOUND",
            Self::OutOfRange => "OUT_OF_RANGE",
            Self::TrackNotFound => "TRACK_NOT_FOUND",
            Self::IndexOutOfBounds => "INDEX_OUT_OF_BOUNDS",
            Self::RenderFailed => "RENDER_FAILED",
            Self::Busy => "BUSY",
            Self::ProposalNotFound => "PROPOSAL_NOT_FOUND",
            Self::Conflict => "CONFLICT",
            Self::RoutingCycleDetected => "ROUTING_CYCLE_DETECTED",
            Self::EntityNotFound => "ENTITY_NOT_FOUND",
            Self::InvalidParameterRange => "INVALID_PARAMETER_RANGE",
            Self::PermissionDenied => "PERMISSION_DENIED",
            Self::NotImplemented => "NOT_IMPLEMENTED",
        }
    }

    /// `true` 表示该错误码出现在 schema 的 `ToolResponse.error.code` enum 里。
    #[must_use]
    pub fn is_schema_contract(self) -> bool {
        Self::SCHEMA_CONTRACT.contains(&self)
    }

    /// `true` 表示该错误码在架构 §7.2 的工具表格里被列出。
    #[must_use]
    pub fn is_documented_tool_code(self) -> bool {
        Self::DOCUMENTED_TOOL_CODES.contains(&self)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 工具的副作用等级（决定 `dryRun` 必须短路掉什么）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideEffect {
    /// 只读：`dryRun` 与真调用在状态上等价（仍然会做参数校验）。
    ReadOnly,
    /// 改变内存中的权威工程状态（Ops Log / 提案分支 / 宏）。
    ProjectState,
    /// ⭐ T-FIX-2003007：改变**会话态** registry（SFZ 乐器 / ARA 绑定），
    SessionState,
    /// 写盘：工程文件、CAS 资产或渲染产物。
    Disk,
    /// 外部副作用：不改工程、不落盘，但在外部服务侧产生状态
    External,
}

impl SideEffect {
    /// 规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ProjectState => "project-state",
            Self::SessionState => "session-state",
            Self::Disk => "disk",
            Self::External => "external",
        }
    }

    /// `true` 表示 `dryRun` 必须真的短路掉副作用。
    #[must_use]
    pub const fn is_side_effecting(self) -> bool {
        !matches!(self, Self::ReadOnly)
    }
}

/// 一个参数的类型与必填性。
#[derive(Clone, Copy, Debug)]
pub struct ParamSpec {
    /// JSON 属性名（`camelCase`，与规范表格一致）。
    pub name: &'static str,
    /// JSON 类型：`boolean` / `string` / `integer` / `number` / `array` / `object`。
    pub json_type: &'static str,
    /// 是否必填。
    pub required: bool,
    /// `minLength`（**Unicode 码点**计数，JSON Schema 语义）；`None` = 不约束。
    pub min_len: Option<usize>,
    /// `maxLength`（**Unicode 码点**计数，JSON Schema 语义）；`None` = 不约束。
    pub max_len: Option<usize>,
    /// `array` 参数的 item schema 构造器；`None` = 不广播 `items`。
    pub items: Option<fn() -> Value>,
    /// `string` 参数的合法值枚举构造器；`None` = 不广播 `enum`。
    pub enum_values: Option<fn() -> Vec<String>>,
    /// 额外的 JSON Schema 广播构造器（object 的 `properties`/`required`、array 的
    pub extra_schema: Option<fn() -> Value>,
    /// 可接受的**兼容别名**（JSON 属性名）；空 = 无别名。
    pub aliases: &'static [&'static str],
    /// 缺省值（JSON Schema `default` 广播）；`None` = 无常数缺省
    /// （缺席即无此语义、或缺省随工程/流派/环境移动，⛔ 不写假常数）。
    pub default: Option<ParamDefault>,
    /// 规范语义。
    pub doc: &'static str,
}

/// 参数缺省值的常数形态（注册表是 `const`，故不用 `serde_json::Value`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParamDefault {
    /// 布尔缺省。
    Bool(bool),
    /// 整数缺省。
    Int(i64),
    /// 浮点缺省。
    Float(f64),
    /// 字符串缺省。
    Str(&'static str),
    /// 字符串数组缺省。
    StrList(&'static [&'static str]),
    /// 空数组缺省（缺席与显式 `[]` 同义时才用）。
    EmptyList,
    /// 空对象缺省（缺席与显式 `{}` 同义时才用）。
    EmptyObject,
}

impl ParamDefault {
    /// 广播进 `tools/list` 的 JSON 形态。
    #[must_use]
    pub fn to_value(self) -> Value {
        match self {
            Self::Bool(value) => Value::from(value),
            Self::Int(value) => Value::from(value),
            Self::Float(value) => Value::from(value),
            Self::Str(value) => Value::from(value),
            Self::StrList(values) => {
                Value::Array(values.iter().map(|value| Value::from(*value)).collect())
            }
            Self::EmptyList => Value::Array(Vec::new()),
            Self::EmptyObject => Value::Object(Map::new()),
        }
    }
}

impl ParamSpec {
    /// 标注缺省值（广播为 JSON Schema `default`）。
    #[must_use]
    pub const fn with_default(mut self, default: ParamDefault) -> Self {
        self.default = Some(default);
        self
    }

    /// 该 JSON 值是否符合本参数声明的类型。
    #[must_use]
    pub fn accepts(&self, value: &Value) -> bool {
        match self.json_type {
            "boolean" => value.is_boolean(),
            "string" => value.is_string(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "number" => value.is_number(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            "string|object" => value.is_string() || value.is_object(),
            // T-FIX-2020992: 显式 null 与缺省同义的参数（如 set_macro
            // mappings，客户端常序列化显式 null）。
            "array|null" => value.is_array() || value.is_null(),
            _ => false,
        }
    }
}

/// 注册表 `json_type` 的广播形态：联合类型（`string|object`、`array|null`）
/// 广播为 JSON Schema 的 type 数组，单一类型保持字符串。
fn json_type_value(json_type: &'static str) -> Value {
    if json_type.contains('|') {
        Value::Array(json_type.split('|').map(Value::from).collect())
    } else {
        Value::from(json_type)
    }
}

/// 所有工具共有的两个参数 [MCP-TOOL-001..010, 架构 §7.2 前言]。
pub const COMMON_PARAMS: [ParamSpec; 2] = [
    ParamSpec {
        name: DRY_RUN_PARAM,
        json_type: "boolean",
        required: false,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        default: Some(ParamDefault::Bool(false)),
        doc: "只读模拟：只校验参数/领域合法性，不改状态",
    },
    ParamSpec {
        name: IDEMPOTENCY_KEY_PARAM,
        json_type: "string",
        required: false,
        // T-FIX-2020680 (ISS-MYA8IQV5-D7E691)：空串曾被静默当作未传，
        // 调用方以为重试被去重/冲突检查，实际完全没有。空键必须响亮拒绝。
        min_len: Some(1),
        max_len: Some(256),
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        default: None,
        doc: "幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；重放顶层恒标 `applied:false` 并附 `currentState` 摘要（含 snapshotRevision/historyCommits/dirty/placementCount/undoable 等）；首次执行后模型被改过（含 undo/redo）时另标 `stateChangedSinceFirstExecution:true`，并在 `data`/`structuredContent` 与文本摘要同步披露，绝不把旧编辑回执当普通新成功。同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键。",
    },
];

/// 一个工具的全部规范信息。
#[derive(Clone, Copy, Debug)]
pub struct ToolSpec {
    /// 规范 ID（`MCP-TOOL-001` … `MCP-TOOL-010`）。
    pub spec_id: &'static str,
    /// 工具名（`yeban_*`）。
    pub name: &'static str,
    /// 分发延迟类别（T-FIX-2006632：查询类 / 编辑类 / 长任务类），
    pub category: ToolCategory,
    /// 领域语义一句话。
    pub summary: &'static str,
    /// 调用该工具需要的作用域 [ARCH-SEC-002]。
    pub scope: Scope,
    /// 副作用等级。
    pub side_effect: SideEffect,
    /// 工具**特有**参数（公共的 `dryRun` / `idempotencyKey` 由 [`ToolSpec::all_params`] 追加）。
    pub params: &'static [ParamSpec],
    /// 规范表格里列出的错误码。
    pub errors: &'static [ErrorCode],
}

impl ToolSpec {
    /// 公共参数 + 工具特有参数（顺序稳定：公共在前）。
    #[must_use]
    pub fn all_params(&self) -> Vec<&'static ParamSpec> {
        COMMON_PARAMS.iter().chain(self.params.iter()).collect()
    }

    /// 按名查找参数。
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&'static ParamSpec> {
        self.all_params().into_iter().find(|spec| spec.name == name)
    }

    /// 必填参数清单。
    #[must_use]
    pub fn required_params(&self) -> Vec<&'static ParamSpec> {
        self.all_params()
            .into_iter()
            .filter(|spec| spec.required)
            .collect()
    }

    /// 校验实参（**纯函数**，`dryRun` 与真调用共用同一条校验）。
    pub fn validate_arguments(&self, arguments: &Map<String, Value>) -> Result<(), ToolCallError> {
        let specs = self.all_params();
        for spec in &specs {
            match arguments.get(spec.name) {
                Some(value) => {
                    if !spec.accepts(value) {
                        return Err(ToolCallError::InvalidParam {
                            name: spec.name.to_owned(),
                            expected: spec.json_type,
                        });
                    }
                    if spec.json_type == "string"
                        && let Some(text) = value.as_str()
                    {
                        let length = text.chars().count();
                        if spec.min_len.is_some_and(|min| length < min)
                            || spec.max_len.is_some_and(|max| length > max)
                        {
                            return Err(ToolCallError::ParamLengthOutOfRange {
                                name: spec.name.to_owned(),
                                min: spec.min_len,
                                max: spec.max_len,
                            });
                        }
                        // T-FIX-2020981 (ISS-MYBFHOI6-FE2D23)：纯空白键长度
                        // 合法却会作字面共享键，任何传空白者互相碰撞；
                        // 与空串同口径响亮拒绝。全部工具共用 COMMON_PARAMS
                        // 且校验只在此定义一次，逐工具入口自动覆盖。
                        if spec.name == IDEMPOTENCY_KEY_PARAM && text.trim().is_empty() {
                            return Err(ToolCallError::BlankParam {
                                name: spec.name.to_owned(),
                            });
                        }
                    }
                }
                None if spec.required => {
                    if spec.name == "trackId" && placement_carries_its_own_track(arguments) {
                        continue;
                    }
                    // 重链形态只认缺失 hash + path：既有 clip 名与索引许可
                    // 原样保留，name/license 条件免填（给了仍校验）。
                    if self.name == "yeban_import_audio"
                        && matches!(spec.name, "name" | "license")
                        && arguments.contains_key("relinkMissingAssetHash")
                    {
                        continue;
                    }
                    return Err(ToolCallError::MissingParam {
                        name: spec.name.to_owned(),
                    });
                }
                None => {}
            }
        }
        for key in arguments.keys() {
            if key.starts_with('_') {
                continue;
            }
            if !specs.iter().any(|spec| spec.name == key) {
                return Err(ToolCallError::UnknownParam { name: key.clone() });
            }
        }
        Ok(())
    }
}

/// `arguments` 的 `placement.add` 是否自带目标轨（T-FIX-709）。
fn placement_carries_its_own_track(arguments: &Map<String, Value>) -> bool {
    arguments
        .get("placement")
        .and_then(Value::as_object)
        .is_some_and(|object| {
            let kind = object.get("kind").and_then(Value::as_str).unwrap_or("add");
            kind == "add" && object.get("trackId").is_some()
        })
}

/// 参数概要的简写构造（保持注册表可读）。
const fn param(
    name: &'static str,
    json_type: &'static str,
    required: bool,
    doc: &'static str,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type,
        required,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        default: None,
        doc,
    }
}

/// 带**长度约束**的参数（`minLength` / `maxLength`，Unicode 码点计数）。
const fn bounded_param(
    name: &'static str,
    json_type: &'static str,
    required: bool,
    doc: &'static str,
    min_len: Option<usize>,
    max_len: Option<usize>,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type,
        required,
        min_len,
        max_len,
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        default: None,
        doc,
    }
}

/// `array` 参数，带一个**广播给 `tools/list` 的 item schema**。
const fn array_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    items: fn() -> Value,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "array",
        required,
        min_len: None,
        max_len: None,
        items: Some(items),
        enum_values: None,
        extra_schema: None,
        aliases: &[],
        default: None,
        doc,
    }
}

/// `array` 参数，带 item schema 与数组级约束广播（如 `minItems`）。
const fn array_param_extra(
    name: &'static str,
    required: bool,
    doc: &'static str,
    items: fn() -> Value,
    extra_schema: fn() -> Value,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "array",
        required,
        min_len: None,
        max_len: None,
        items: Some(items),
        enum_values: None,
        extra_schema: Some(extra_schema),
        aliases: &[],
        default: None,
        doc,
    }
}

/// `string` 参数：合法值由单一真相在调用时生成，广播成 JSON Schema 的 `enum`。
fn export_musicxml_formats() -> Vec<String> {
    ["musicxml", "cueSheetText", "cueSheetCsv"]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

const fn enum_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    enum_values: fn() -> Vec<String>,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "string",
        required,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: Some(enum_values),
        extra_schema: None,
        aliases: &[],
        default: None,
        doc,
    }
}

/// 带**长度上界**且有合法值枚举的 `string` 参数（`enum_param` + `max_len`）。
const fn enum_bounded_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    enum_values: fn() -> Vec<String>,
    min_len: Option<usize>,
    max_len: Option<usize>,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type: "string",
        required,
        min_len,
        max_len,
        items: None,
        enum_values: Some(enum_values),
        extra_schema: None,
        aliases: &[],
        default: None,
        doc,
    }
}

/// 带额外 JSON Schema 广播的参数（object 嵌套约束 / array items+maxItems）。
const fn schema_param(
    name: &'static str,
    json_type: &'static str,
    required: bool,
    doc: &'static str,
    extra_schema: fn() -> Value,
) -> ParamSpec {
    ParamSpec {
        name,
        json_type,
        required,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: None,
        extra_schema: Some(extra_schema),
        aliases: &[],
        default: None,
        doc,
    }
}

/// 带**兼容别名**的参数（别名在解析后规范成 `name`）。
const fn aliased_typed_param(
    name: &'static str,
    json_type: &'static str,
    required: bool,
    doc: &'static str,
    aliases: &'static [&'static str],
) -> ParamSpec {
    ParamSpec {
        name,
        json_type,
        required,
        min_len: None,
        max_len: None,
        items: None,
        enum_values: None,
        extra_schema: None,
        aliases,
        default: None,
        doc,
    }
}

/// 带**兼容别名**的字符串参数（别名在解析后规范成 `name`）。
const fn aliased_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    aliases: &'static [&'static str],
) -> ParamSpec {
    aliased_typed_param(name, "string", required, doc, aliases)
}

/// 带**兼容别名**的整数参数（例如 `expectedRevision` / `snapshotRevision`）。
const fn aliased_integer_param(
    name: &'static str,
    required: bool,
    doc: &'static str,
    aliases: &'static [&'static str],
) -> ParamSpec {
    aliased_typed_param(name, "integer", required, doc, aliases)
}

/// `stylePreset` 的完整合法值集合 —— **直接**由 theory 的 `GenreLibrary::ids`
#[must_use]
pub fn style_preset_enum() -> Vec<String> {
    yeban_theory::genre::GenreLibrary::ids()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// `yeban_render_master.format` 的完整合法值集合 —— **直接**取自
#[must_use]
pub fn render_master_formats() -> Vec<String> {
    crate::domain::render::FORMATS
        .iter()
        .map(|value| (*value).to_owned())
        .collect()
}

/// `yeban_render_master.automationDetail` 的合法值（与解析层同一份词表）。
#[must_use]
pub fn render_master_automation_detail_modes() -> Vec<String> {
    vec!["summary".to_owned(), "full".to_owned()]
}

/// `yeban_list_proposals.kind` 的完整合法值集合 —— **直接**取自
#[must_use]
pub fn proposal_kind_enum() -> Vec<String> {
    crate::domain::proposal::PROPOSAL_KINDS
        .iter()
        .map(|value| (*value).to_owned())
        .collect()
}

/// `get_song_overview.resolution` 的完整合法值集合 —— **直接**由
#[must_use]
pub fn song_overview_resolutions() -> Vec<String> {
    crate::domain::song_overview::Resolution::ALL
        .iter()
        .map(|value| value.as_str().to_owned())
        .collect()
}

/// `get_song_overview.profile` 的完整合法值集合 —— **直接**由
#[must_use]
pub fn song_overview_profiles() -> Vec<String> {
    crate::domain::song_overview::Profile::ALL
        .iter()
        .map(|value| value.as_str().to_owned())
        .collect()
}

/// `get_song_overview.format` 的完整合法值集合 —— **直接**由
#[must_use]
pub fn song_overview_formats() -> Vec<String> {
    crate::domain::song_overview::OverviewFormat::ALL
        .iter()
        .map(|value| value.as_str().to_owned())
        .collect()
}

/// `yeban_correct_pitch.scale` 的完整合法值集合 —— **直接**由
#[must_use]
pub fn correct_pitch_scales() -> Vec<String> {
    yeban_otcp::VALID_SCALES
        .iter()
        .map(|value| (*value).to_owned())
        .collect()
}

/// `yeban_correct_pitch.mode` 的完整合法值集合 —— **直接**由
#[must_use]
pub fn correct_pitch_modes() -> Vec<String> {
    crate::domain::otcp::CORRECT_PITCH_MODES
        .iter()
        .map(|value| (*value).to_owned())
        .collect()
}

/// `yeban_record_wav.sampleRate` 的完整合法值集合（整数 enum）—— **直接**由
#[must_use]
pub fn sample_rate_enum_schema() -> Value {
    serde_json::json!({
        "enum": yeban_model::SampleRate::ALL
            .iter()
            .map(|rate| rate.hz())
            .collect::<Vec<u32>>(),
    })
}

/// `beatGrouping` 的 item schema（`ADR-0046` D5）：逐项 = 该组的拍数，正整数。
#[must_use]
pub fn beat_grouping_items() -> Value {
    serde_json::json!({ "type": "integer", "minimum": 1 })
}

/// `yeban_render_master.outputs[]` 的 item schema：字段名与顶层单输出参数
/// `path` / `startTick` / `endTick` 对齐。
#[must_use]
pub fn render_output_items() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["path"],
        "additionalProperties": false,
        "properties": {
            "path": {
                "type": "string",
                "minLength": 1,
                "maxLength": crate::domain::render::MAX_OUTPUT_PATH_CHARS,
            },
            "startTick": { "type": "integer", "minimum": 0 },
            "endTick": { "type": "integer", "minimum": 0 },
        },
    })
}

/// `yeban_render_master.threads` 的 JSON Schema 范围（上限与域层常量同源）。
#[must_use]
pub fn render_threads_extra_schema() -> Value {
    serde_json::json!({
        "minimum": 1,
        "maximum": crate::domain::render::MAX_RENDER_THREADS,
    })
}

/// `yeban_render_master.outputs[]` 的数组级约束（上限与域层常量同源）。
#[must_use]
pub fn render_outputs_extra_schema() -> Value {
    serde_json::json!({
        "minItems": 1,
        "maxItems": crate::domain::render::MAX_RENDER_OUTPUTS,
    })
}

/// `yeban_ara_bind.loopIterations` 的 JSON Schema 范围（与宿主常量同源）。
#[must_use]
pub fn ara_loop_iterations_extra_schema() -> Value {
    serde_json::json!({
        "minimum": 1,
        "maximum": yeban_plugin_host::ara::MAX_LOOP_ITERATIONS,
    })
}

/// `yeban_edit_automation.pointsOffset` 的 JSON Schema 下界（与域层同源）。
#[must_use]
pub fn points_offset_extra_schema() -> Value {
    serde_json::json!({ "minimum": 0 })
}

/// `yeban_edit_automation.pointsLimit` 的 JSON Schema 范围（与域层常量同源）。
#[must_use]
pub fn points_limit_extra_schema() -> Value {
    serde_json::json!({
        "minimum": 1,
        "maximum": crate::domain::automation::MAX_POINTS_LIMIT,
    })
}

/// 正数参数的 JSON Schema 约束（`tempoBpm` 等：严格大于 0）。
#[must_use]
pub fn positive_number_extra_schema() -> Value {
    serde_json::json!({ "exclusiveMinimum": 0 })
}

/// `beatGrouping` 的数组级约束广播（`ADR-0046` D5）：空表在任何拍号上都
#[must_use]
pub fn beat_grouping_extra_schema() -> Value {
    serde_json::json!({ "minItems": 1 })
}

/// `polish_vocal.breathGaps[]` 的数组级约束（上限与域层常量同源）。
#[must_use]
pub fn polish_breath_gaps_extra_schema() -> Value {
    serde_json::json!({ "maxItems": crate::domain::sample_edit::MAX_POLISH_VOCAL_BREATH_GAPS })
}

/// `polish_vocal.notes[]` 的数组级约束（上限与域层常量同源）。
#[must_use]
pub fn polish_notes_extra_schema() -> Value {
    serde_json::json!({ "maxItems": crate::domain::sample_edit::MAX_POLISH_VOCAL_NOTES })
}

/// `polish_vocal.noteEqBands[]` 的数组级约束（上限与域层常量同源）。
#[must_use]
pub fn polish_note_eq_bands_extra_schema() -> Value {
    serde_json::json!({ "maxItems": crate::domain::sample_edit::MAX_POLISH_VOCAL_EQ_BANDS })
}

/// `slice_audio.cuts[]` 的数组级约束（上限与域层常量同源）。
#[must_use]
pub fn slice_cuts_extra_schema() -> Value {
    serde_json::json!({ "maxItems": crate::domain::sample_edit::MAX_SLICE_CUTS })
}

/// `audio_to_midi.onsets[]` 的数组级约束（上限与域层常量同源）。
#[must_use]
pub fn audio_to_midi_onsets_extra_schema() -> Value {
    serde_json::json!({ "maxItems": crate::domain::sample_edit::MAX_AUDIO_TO_MIDI_ONSETS })
}

/// `yeban_correct_pitch.noteOps[]` 的数组级约束（上限与域层常量同源）。
#[must_use]
pub fn correct_pitch_note_ops_extra_schema() -> Value {
    serde_json::json!({ "maxItems": crate::domain::otcp::MAX_CORRECT_PITCH_NOTE_OPS })
}

/// `materialClipIds`/`partTracks` 这类**身份数组**的 item schema
#[must_use]
pub fn entity_id_items() -> Value {
    serde_json::json!({ "type": "string" })
}

/// `paths` 这类**自由字符串数组**的 item schema：逐项 = 一条文件系统路径
#[must_use]
pub fn string_items() -> Value {
    serde_json::json!({ "type": "string" })
}

/// `cuts` / `onsets` 这类**秒数数组**的 item schema：逐项 = 一个有限数（秒）。
#[must_use]
pub fn number_items() -> Value {
    serde_json::json!({ "type": "number" })
}

/// `polish_vocal.breathGaps` 的 item schema：`[startS, endS]` 秒区间。
#[must_use]
pub fn breath_gap_items() -> Value {
    serde_json::json!({
        "type": "array",
        "items": { "type": "number" },
        "minItems": 2,
        "maxItems": 2,
    })
}

/// `polish_vocal.notes` 的 item schema：逐音符精修读数（与
/// `yeban_dsp::vocal_refine::RefinedNote` 同字段；缺省字段按未锚定处理）。
#[must_use]
pub fn refined_note_items() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "preS": { "type": "number" },
            "vopS": { "type": "number" },
            "offS": { "type": "number" },
            "anchored": { "type": "boolean" },
            "confidence": { "type": "number" },
            "f0MedianHz": { "type": "number" },
            "hnrDb": { "type": "number" },
        },
        "additionalProperties": false,
    })
}

/// `polish_vocal.noteEqBands` 的 item schema：逐音符 EQ 条目（与
/// `yeban_dsp::vocal_per_note_eq::NoteEqBand` 同字段）。
#[must_use]
pub fn note_eq_band_items() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "noteIndex": { "type": "integer", "minimum": 0 },
            "centerHz": { "type": "number" },
            "gainDb": { "type": "number" },
            "q": { "type": "number" },
        },
        "required": ["noteIndex", "centerHz", "gainDb", "q"],
        "additionalProperties": false,
    })
}

/// `yeban_render_master` 与 `yeban_render_master_start` 共用的参数表（同一份声明，
const RENDER_MASTER_PARAMS: &[ParamSpec] = &[
    enum_param(
        "format",
        true,
        "**必填**：输出容器/编码，合法值 `wav` / `rf64` / `bw64` / `mp3` / `ogg` / `flac`（`flac` 为 24-bit 无损）；建议 `wav`（PCM 24-bit，兼容性最好）。**没有缺省值**，必须显式给出；缺参错误会给出可直接照抄的合法值。",
        render_master_formats,
    ),
    param(
        "sampleRate",
        "integer",
        false,
        "输出采样率 (Hz); 缺省 = 工程采样率 (`audio_config.sample_rate`), 原样导出不必给、也不重采样; 显式给出且与工程不一致时引擎以该率直接渲染、素材在解码时按目标率重采样 (导入档 rubato sinc, ARCH-DSP-002), 不是对已渲染结果再重采样; 非法值 (非正/非有限/超范围) 仍显式拒绝",
    ),
    param(
        "normalize",
        "boolean",
        false,
        "是否做峰值归一化 (目标满量程)。母带全静音 (峰值 0) 时归一化无法施加, 渲染仍成功但 `data.warnings[]` 报 `code:\"normalizeSilentMaster\"` 且 `data.normalize.applied=false`, 不静默假成功",
    ).with_default(ParamDefault::Bool(false)),
    param(
        "targetLufs",
        "number",
        false,
        "响度目标 (LUFS, ITU-R BS.1770-4 门限积分; 闭区间 [−70, 0])。给了就**施加增益**去够它: 与 CLI `--loudness-target` 同一份伺服 (增益 = 目标 − 实测, 真峰值上限 −1.0 dBTP), 施加后按 ±0.5 LU 容差复测判定; 结果在 `data.loudness`。已达标时增益恒为 0、产物逐字节不变。施加后仍未达标 ⇒ `RENDER_FAILED`。不给则只报实测读数。先降 crest 再补增益见 `masteringClipper`",
    ),
    param(
        "targetRmsDb",
        "number",
        false,
        "RMS 目标 (dBFS, 闭区间 [−60, 0])。给了就**施加增益**使交付信号 RMS 够它: 口径 = 交付声道布局全样本 RMS (channels=1 时为下混后单声道), 样本峰值上限 −1.0 dBFS 截断, 施加后按 ±0.5 dB 容差复测判定, 结果在 `data.rms`; 截断/静音未达标 ⇒ `RENDER_FAILED`。与 `targetLufs` **互斥** (同给 ⇒ `INVALID_PARAMETER_RANGE`); 与 `normalize` 同给时 normalize 被覆盖并报 warning。不给则只在 `data.rms` 报实测 RMS",
    ),
    param(
        "channels",
        "integer",
        false,
        "交付声道数: `2` = 立体声 (缺省, 与旧行为逐字节一致); `1` = `(L+R)/2` 下混单声道导出 (帧数不变, 容器 fmt 声道数=1)。其它值 ⇒ `INVALID_PARAMETER_RANGE` 并给出 accepted [1, 2]",
    ).with_default(ParamDefault::Int(2)),
    param(
        "masteringClipper",
        "object",
        false,
        "软削波段: 只与 `targetLufs` 同给时生效 (单独给 ⇒ `INVALID_PARAMETER_RANGE`)。流程 = clipper 先降 crest → 增益伺服补剩余增益 → 真峰值上限 −1.0 dBTP 兜底。子键全可选: `driveDb` [0, 24] 缺省 6 / `ceilingDb` [−6, 0] 缺省 −1 / `kneeDb` [0, 6] 缺省 3 / `mix` [0, 1] 缺省 1 (mix<1 时干声绕过削波器, `targetLufs` 可能到不了 —— 可达上限见 `data.loudness.reachableIntegratedLufs`) / `oversample` 1|2|4|8 缺省 4 / `curve` 0|1|2 缺省 0 (0=指数软膝, 1=全幅tanh, 2=膝点tanh)。未知子键/非数字/越界 ⇒ `INVALID_PARAMETER_RANGE` 并点名子键",
    ),
    param(
        "masteringLimiter",
        "object",
        false,
        "前瞻真峰值砖墙限幅器: 可与 `targetLufs`/`targetRmsDb` 闭环响度伺服联动（先拉响度再限峰并迭代收口到目标响度），也可单独启用。子键全可选: `ceilingDb` [−12, 0] 缺省 −1.0 / `thresholdDb` [−24, 0] 缺省同 ceilingDb / `releaseMs` [5, 2000] 缺省 60 / `lookahead` [1, 192] 缺省 48 / `truePeak` bool 缺省 true。另外 `autoLimiter: true` 在设了 `targetLufs`/`targetRmsDb` 时也会自动挂接砖墙限幅器参与伺服闭环",
    ),
    bounded_param(
        "path",
        "string",
        false,
        "输出路径; 缺省为 <工程文件 stem>.master.<format> (与工程同目录)",
        None,
        Some(1024),
    ),
    param(
        "frames",
        "integer",
        false,
        "显式总帧数 (整数, 1..=172800000)。缺省 = 按工程末端推导。用途: 与 CLI `--export-wav --wav-frames` 的帧数逐帧对齐。与 `durationSeconds` 二选一: 同给必须指向同一个帧数, 否则 `INVALID_PARAMETER_RANGE`。大于工程末端 ⇒ 末尾补静音; 小于 ⇒ 裁掉末端。补出的静音尾 > 5 秒且 > 内容时长 25% 时 `data.warnings[]` 报一条 `code:\"silentTailPadding\"` (含 `contentEndsAtSeconds`/`silentTailSeconds`, 导出长度不改)",
    ),
    param(
        "durationSeconds",
        "number",
        false,
        "显式总时长 (秒, 有限且 > 0)。帧数 = round(秒 × sampleRate) (请求的采样率, ⛔ 不是工程采样率)。与 `frames` 二选一 (同给必须一致); 换算后 0 帧或超过 172800000 帧 ⇒ 显式拒绝。远超工程内容终点 (静音尾 > 5 秒且 > 内容时长 25%) 时末尾补静音且 `data.warnings[]` 报 `code:\"silentTailPadding\"` (含 `contentEndsAtSeconds`/`silentTailSeconds`, 导出长度不改)",
    ),
    param(
        "startTick",
        "integer",
        false,
        "部分渲染区间起点 (tick, ≥ 0, 左闭)。与 `endTick` 一起圈定区间: 真区间渲染 (只按区间编译、音源 seek 到起点起渲, ⛔ 不是先渲全程再切)。跨起点的音符由引擎音源预滚追补; 起点前已结束内容的尾音不带入。缺省 = 工程起点; 只给一端时另一端取工程首/尾。统计与 `targetLufs` 只算区间。负数/小数/`startTick >= endTick`/与 `contributions` 同给 ⇒ `INVALID_PARAMETER_RANGE`; 换算成帧后为空或起点已越过内容末端 ⇒ `RENDER_FAILED`; 终点越过内容末端则钳位到内容边界渲染, `data.warnings[]` 报 `code:\"renderRangeClampedToContentEnd\"` (含原区间/钳位后区间/`clampedFrames`), `data.renderRange` 的 `endTick` 报钳位后实际生效值并另带 `requestedEndTick`/`effectiveEndTick`/`requestedEndFrame`/`clampedFrames`，warning 同步披露请求与实际 endTick; 但请求区间换算帧数超过单次上限 172800000 帧 (1 小时 @48kHz) ⇒ `RENDER_FAILED` 响亮拒绝、不落盘 (detail 含 `requestedFrames`/`maxFrames`, `stateChanged:false`), 不钳位放行, 钳位只适用于上限内区间",
    ).with_default(ParamDefault::Int(0)),
    param(
        "endTick",
        "integer",
        false,
        "部分渲染区间终点 (tick, ≥ 0, 右开)。语义与校验见 `startTick`; 缺省 = 本次全程渲染的末端",
    ),
    param(
        "sectionId",
        "string",
        false,
        "可选：按 section 身份（ULID）渲染该段落区间（等价 startTick/endTick=section 区间），回执回显 sectionId/sectionName；与 startTick/endTick 混给响亮拒绝",
    ),
    param(
        "sectionName",
        "string",
        false,
        "可选：按 section 名精确渲染该段落区间（同名多个响亮拒绝并给候选）；回执回显 section 身份",
    ),
    param(
        "tailSeconds",
        "number",
        false,
        "额外尾音延展时长 (秒, 0..=30)。加在主渲染时长之后；省略或 0 不追加任何隐式尾巴（默认严格按请求/内容时长输出），显式 N 恰追加 N 秒，回执用 effectiveTailSeconds / effectiveTailSource 披露实际超出内容末端的尾长与来源。单次渲染帧上限按主渲染帧数加尾巴帧数的输出总帧数计（上限 172800000 帧），总帧数超限响亮拒绝并在错误里给出 frames/baseFrames/tailFrames/maxFrames。非零值与 startTick/endTick 部分渲染区间同给 ⇒ InvalidParameterRange（不能静默越过 endTick；要留尾请把 endTick 后移）",
    ).with_default(ParamDefault::Float(0.0)),
    param(
        "preRollSeconds",
        "number",
        false,
        "区间渲染内部预滚时长 (秒, 0..=10)。仅 `startTick > 0` 时在区间起点前内部预热有状态效果器（缺省 2.0 s；传 0 关闭）[P0-3]。预滚样本不写入输出、不增加输出帧数或时长，输出首帧即区间起点，不是前置静音；响应 `data.preRoll` 披露 mode=internalWarmUpDiscarded、effectiveSeconds、实际 appliedFrames（钳到起点帧）与 outputFramesAdded=0，全程渲染显式给该参数时 appliedFrames=0 并同样披露",
    ).with_default(ParamDefault::Float(2.0)),
    param(
        "contributions",
        "boolean",
        false,
        "逐轨贡献读数: 缺省 false = 不额外渲染 (`data.contributions` 不出现, 写盘字节不变)。true = 对每条非 master 轨各渲染一次\"只静音该轨\", 在 `data.contributions[]` 报 `{trackId, name, alreadyMuted, deltaRmsDbfs, deltaPeakDbfs}` (两次未归一化母带逐样本差的 RMS/峰值; 无差异或渲染前已静音 ⇒ null)。成本 = 1 + 未静音轨数次额外渲染。与 `startTick`/`endTick` 同给 ⇒ `INVALID_PARAMETER_RANGE`",
    ).with_default(ParamDefault::Bool(false)),
    enum_param(
        "automationDetail",
        false,
        "`data.automation.tracks` 的返回粒度：缺省 `summary` = 折叠已成功应用的逐轨逐 lane 详情，只保留未成功应用的 lanes（`evaluable && !applied`）与顶层计数；响应内 `data.automation.tracksOmitted` / `tracksOmittedLanes` / `detailHint` 会响亮标明被省略的数量及如何取回。`full` = 返回全量逐轨逐 lane 详情（旧行为）。两者均不改变音频、peak、loudness 等实测结果",
        render_master_automation_detail_modes,
    ).with_default(ParamDefault::Str("summary")),
    schema_param(
        "threads",
        "integer",
        false,
        "审评 2026-10-31（P1-1）: 显式渲染线程数（正整数，范围 1..=64）。缺省 = 多线程默认路径（可用并行度；Nightfall v1）；输出与单线程逐字节相同（固定顺序汇聚，与线程数无关）。超过上限 64 时钳位到 64 并产出 `warnings[]` 的 `threadsClamped`（含 requestedThreads / effectiveThreads / maxThreads），绝不原样透传/回显不可达线程数；`data.request.threads` 回显实际生效值，`data.request.threadsRequested` 回显原始请求值（未给为 null）。0 / 负数 / 非整数 ⇒ INVALID_PARAMETER_RANGE",
        render_threads_extra_schema,
    ),
    param(
        "maxSampleFiles",
        "integer",
        false,
        "每条采样器轨最多读多少个**不同**样本文件 (去重后); 缺省 1024, `0` = 不限。与 `yeban_load_sfz` 的同名上限同一份解析实现与缺省值。逐轨记账 (已解码 PCM 跨轨共享)。截断如实进 `data.sources[].sampler` 的记账字段, 预算在 `data.request.sampleLimits` 回显",
    ).with_default(ParamDefault::Int(1024)),
    param(
        "maxSampleFrames",
        "integer",
        false,
        "每条采样器轨最多读入多少帧 (合计, 按解码后规模算); 缺省 134217728, `0` = 不限。缺省取 2^27: 过单文件字节门的文件必过本门, 本门只约束同轨多文件合计。采样器轨没有正弦回退: 被本门截断的音区就是数字静音, 截断如实记账在 `data.sources[].sampler`。逐轨记账; 已解码 PCM 由一次渲染内的共享池复用",
    ).with_default(ParamDefault::Int(134217728)),
    param(
        "adm",
        "object",
        false,
        "**仅 BW64**：ADM 元数据块对象，子键全可选 `axml` / `bxml` / `sxml` / `chna`，值为原样负载的非空字符串。给出任一块时 `format` 必须是 `bw64`（否则 `INVALID_PARAMETER_RANGE`）。四个块都缺省 ⇒ 不写任何 ADM chunk，`data.admChunks` 为空且 `data.admNote` 明说未写；给了就按 BS.2088 顺序 axml → bxml → sxml → chna 写在 bext/data 之前，`data.admChunks` 逐一列出",
    ),
    param(
        "targetTruePeakDb",
        "number",
        false,
        "多轮母带目标真峰值上限（dBTP，−12.0..=0.0，缺省 −1.0）。与 `targetLufs` 同给时启用母带前级多轮自动对齐，并在 `data.masterAlignment` 返回每轮 `{pass, lufs, peak, truePeakDbtp, deltaDb, preGainDb}` 与 `converged`/`reason`/`advice`",
    ).with_default(ParamDefault::Float(-1.0)),
    param(
        "toleranceLu",
        "number",
        false,
        "多轮母带目标响度容差（LU，0.01..=2.0，缺省 0.5，与单轮判定同口径）。与 `targetLufs` 同给时启用母带前级多轮自动对齐",
    ).with_default(ParamDefault::Float(0.5)),
    param(
        "maxPasses",
        "integer",
        false,
        "多轮母带响度自动对齐最大迭代轮数（1..=8，多轮模式缺省 3）。与 `targetLufs` 同给时启用母带前级多轮自动对齐；达到上限或限幅/真峰值饱和仍未收敛时响亮返回 `RENDER_FAILED`（`outputWritten = false`，不落盘），`error.data.masterAlignment.converged = false` 并带明确 `reason`/`advice`",
    ).with_default(ParamDefault::Int(3)),
    param(
        "autoHeadroomPeakDb",
        "number",
        false,
        "REQ-11：母带前级自动余量目标峰值（dBFS，−24.0..=12.0）。给定时先探测 pre-master 峰值并自动写入前级增益再走母带链；回执 `data.headroomCalibration` 报告实际采用的增益",
    ),
    param(
        "disableCorrections",
        "boolean",
        false,
        "REQ-14：是否旁通全部标注为补偿/校声角色的设备（默认 false）。为 true 时渲染与手工删除这些补偿设备逐采样一致，用于 A/B 对照",
    ).with_default(ParamDefault::Bool(false)),
    param(
        "autoLimiter",
        "boolean",
        false,
        "Optional hot-mix limiter matching GUI default policy (default false: explicit-only). When true without targetLufs/targetRmsDb, peaks above -0.1 dBTP are limited before encoding; when true with targetLufs/targetRmsDb (and masteringLimiter unset), engages a lookahead true-peak brickwall limiter in the loudness servo loop; receipts report limiterPolicy.",
    ).with_default(ParamDefault::Bool(false)),
    array_param_extra(
        "outputs",
        false,
        "批量多集导出（仅同步 `yeban_render_master`；异步 start 给 outputs 响亮拒 `renderOutputsAsyncUnsupported`）。每项 `{path, startTick?, endTick?}` 字段名/校验与顶层单输出参数一致，按数组顺序逐项排队渲染并逐项返回 `{index, path, startTick, endTick, success, rendered, fileWritten, bytes, durationMs, sha256, ...}`；子项路径非法（扩展名与 format 不符、占位符、.yeban/锁文件、沙箱外等）整批预检拒绝、零渲染零落盘并标注 `index`；其余一项失败不吞其余项结果（失败项带 `reason`/`message`/`error`，其余项仍落盘并在 `data.outputs[]` 列出），任一失败整体返回 error（`data.ok=false`, `data.partial`, `data.batchSummary` 如实计数，⛔ 不假成功）。空数组 `renderOutputsEmpty`、超过上限 `renderOutputsLimitExceeded`（maxOutputs=64）、重复 path `renderOutputsDuplicatePath`、越界/反向区间 `renderOutputsInvalidRange`、与顶层 path/startTick/endTick 混给 `renderOutputsWithScalarSelector`、与 contributions 或非零 tailSeconds+区间混给均响亮拒绝；目标文件已存在且 overwrite=false 按单输出口径 `CONFLICT/exportTargetExists` 逐项拒绝覆盖并披露，⛔ 静默覆盖。不传 outputs 时旧单输出调用与响应逐位兼容。",
        crate::tools::render_output_items,
        crate::tools::render_outputs_extra_schema,
    ),
    param(
        "overwrite",
        "boolean",
        false,
        "Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists)",
    ).with_default(ParamDefault::Bool(false)),
];

/// [`TOOL_COUNT`] 个工具，**规范顺序**（`MCP-TOOL-001..010` 在前，D45/D46 及后续的扩展在后）。
pub const TOOLS: [ToolSpec; TOOL_COUNT] = [
    ToolSpec {
        spec_id: "MCP-TOOL-001",
        name: "yeban_open_project",
        category: ToolCategory::Edit,
        summary: concat!(
            "校验排他锁并打开指定 `.yeban` 工程; `sample` 可打开内置样本的可写副本; `create:true` 时从零建一个可渲染的工程 (主总线在路由图里); 回执恒带 `pendingRenders`：异步 render 是会话内状态不随工程持久化，重开不恢复上一会话未完成 render、旧 renderId 在新会话不可查，本会话 pending 任务逐条披露",
            " stdio 活跃工程每进程独立; 新会话先 yeban_open_project"
        ),
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "path",
                "string",
                false,
                "工程文件路径 (打开已有容器时必填; 给 `sample` 时可省略, 此时落到临时目录的唯一新文件并回填实际路径)",
                None,
                Some(1024),
            ),
            param(
                "readOnly",
                "boolean",
                false,
                "以只读方式打开 (取共享读锁 SharedRead，不取排他写锁；与存活的排他写者互斥，冲突返回 PROJECT_LOCKED); 与 `sample` 同给 ⇒ `INVALID_PARAMETER_RANGE` (样本总是打开为可写副本)",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMigrate",
                "boolean",
                false,
                "打开含旧版 `Aux -> Aux` 路由边的工程时，在内存中自动迁移为合法 `Bus -> Bus` / 目标路由边后再校验打开（默认 false；不自动改盘，需显式保存）",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "migrationDryRun",
                "boolean",
                false,
                "只读预览旧版 `Aux -> Aux` 路由边的迁移计划（`steps[]`），不打开工程也不改盘",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "sample",
                "string",
                false,
                "打开内置样本为**可写副本**: `default` (6 轨演示夹具), `filled` (丰富样本), `empty` (空工程 + 主总线); `demo` 是 `default` 的别名。与 `path` 同给 ⇒ 物化到该新路径; 不给 `path` ⇒ 物化到临时目录的唯一新文件 (回执 `path` 报明实际路径), 该临时副本在 `yeban_close_project` 时自动回收; 要保留请用 `yeban_save_project` 另存。未知名字 ⇒ `INVALID_PARAMETER_RANGE` 并回传 `available` 列表; 目标已存在 ⇒ `CONFLICT`, 绝不覆盖",
            ),
            param(
                "create",
                "boolean",
                false,
                "从零新建工程 (默认 false = 打开已存在的容器)。缺省创建主总线、MIDI 轨 `Track 1`（−12 dB）和一小节的四音 `Motif`。创建回执的 `data.seed.seedTracks[]` 与 `data.seed.seedClips[]` 列出实际创建的轨道与片段。目标路径已存在 ⇒ `CONFLICT`, 绝不静默覆盖; 与 `readOnly:true` 同给 ⇒ `INVALID_PARAMETER_RANGE`; 不给它时再给 `title`/`bpm`/`timeSignature`/`seed` 里任何一个 ⇒ `INVALID_PARAMETER_RANGE` (`createOnlyParameter`, 绝不静默丢弃)",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "title",
                "string",
                false,
                "`create:true` 时的工程标题 (缺省 `Untitled`)",
                None,
                Some(200),
            ).with_default(ParamDefault::Str("Untitled")),
            param(
                "bpm",
                "number",
                false,
                "`create:true` 时的速度 (BPM, 模型区间 20..=999; 缺省 120)",
            ).with_default(ParamDefault::Float(120.0)),
            schema_param(
                "timeSignature",
                "string|object",
                false,
                "`create:true` 时的拍号; **写侧接受两种等价形状**: \"N/D\" 文本 (例 \"3/4\"、\"6/8\") 或对象 {\"numerator\":3,\"denominator\":4} (即 `yeban_query_project` 的回读形状, 可原样写回); 缺省 4/4。**读侧**恒为对象 {\"numerator\":N,\"denominator\":D}。取值由模型层 `TimeSignature::validate` 判决: 分子 1..=32, 分母 ∈ {1,2,4,8,16,32}; 形状错误 (含对象缺键/未知键/非整数) ⇒ `INVALID_PARAMETER_RANGE` 并给可照抄示例; 取值越界 ⇒ `OUT_OF_RANGE`。不给 `create` 时给它 ⇒ `INVALID_PARAMETER_RANGE` (`createOnlyParameter`)",
                ToolSpec::time_signature_schema,
            ).with_default(ParamDefault::Str("4/4")),
            param(
                "seed",
                "object",
                false,
                "`create:true` 种子内容对象: `{trackCount?: 0..=8, clipName?: string, notes?: [{pitch: 0..=127, durationTicks: >=1, startTick?: >=0, velocity?: 1..=127}], sampler?: string, muted?: boolean, enabled?: boolean}`；未知子键/未知音符键一律拒绝（`unknownSeedField` / `unknownSeedNoteField`）。`trackCount: 0` 只建 Master 轨与路由节点（空工程；不建种子轨、Motif 片段与摆放；`renderReady=false`）；`trackCount: 0` 时给 `sampler` 响亮拒绝（无种子轨可绑）。`trackCount: N` 给每条新建 MIDI 轨各配独立种子片段+摆放（显式 `notes: []` 时只建轨道，`data.seed.seedClips` 为空数组）；`muted: true` 静音种子轨，`enabled: false` 关闭种子片段/轨；`sampler` 是 SFZ 路径，受与 `setTrackSampler` 同一格式守卫（非空、含可见基字、无控制/零宽字符、≤1024 码点、不含 `..` 路径穿越分量），**只绑第一条种子轨**（Track 1；trackCount>1 时其余轨不绑，不静默全绑）；缺省不绑；路径不存在等 preflight 缺失会令 `seed.renderReady=false` 并同步披露到顶层 `warnings`、`missingAudioAssets` 与 `missingAudioAssetCount`。缺省 = MIDI 轨 `Track 1`（−12 dB）+ 四音 `Motif` + 一小节摆放（立即可渲染）。计数：`trackCount` 只数非 Master 轨；query 的 `project` 保留原始 `tracks` 并另给 `nonMasterTrackCount`",
            ),
        ],
        errors: &[
            ErrorCode::ProjectLocked,
            ErrorCode::FileNotFound,
            ErrorCode::Conflict,
            ErrorCode::RoutingCycleDetected,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-002",
        name: "yeban_save_project",
        category: ToolCategory::Edit,
        summary: concat!(
            "将内存权威状态与 CAS 资产原子刷盘; 有未完成异步 render 时回执带 `pendingRenders` 与 `warnings[kind=pendingRenders]`：render 不随工程落盘，done 前结束会话将放弃任务且新会话无法恢复旧 renderId，须先等待或用 yeban_render_master_cancel 取消排队中或运行中的任务；保存前会校验既有 `.bak`/`.bak.N` 是否为可读 `.yeban` 容器，损坏备份被丢弃且不晋升为更老世代，回执 `warnings[]` 报 `corruptBackupDiscarded`（含 path/generation/bytes/action/discarded）",
            " stdio 活跃工程每进程独立; 新会话先 yeban_open_project"
        ),
        scope: Scope::AppSave,
        side_effect: SideEffect::Disk,
        params: &[
            param("force", "boolean", false, "忽略未保存标记强制落盘；源文件自打开/上次保存后被外部改写或删除时，保存与另存为默认响亮拒绝（externalFileChanged），force:true 才显式接受以内存快照覆盖/另存").with_default(ParamDefault::Bool(false)),
            bounded_param(
                "path",
                "string",
                false,
                "可选**另存为**目标: 给一个与活跃工程不同的新路径时, 内容写到该文件并把活跃工程切换过去 (后续保存落新文件); 目标已存在 ⇒ `CONFLICT`。只读工程不给 `path` 会被拒, 错误 hint 指向本参数",
                None,
                Some(1024),
            ),
            param(
                "includeUserPresets",
                "boolean",
                false,
                "导出时是否带出用户预制（设计稿 §5；缺省 true = 物化进包，条目名 `presets/user/<id>.json`，一律 stored；false = 不内嵌，接收方打开缺用户预制会响亮报错）。收据 `embeddedPresets` 如实报内嵌预制数、字节数与本取值",
            ).with_default(ParamDefault::Bool(true)),
        ],
        errors: &[ErrorCode::IoError, ErrorCode::DiskFull],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-003",
        name: "yeban_close_project",
        category: ToolCategory::Edit,
        summary: "释放当前工程与 `.yeban.lock`；saveFirst:true（缺省）时先保存，\
                  saveFirst:false 时不保存并丢弃未保存编辑（回执会响亮警告）；\
                  回执恒带 `pendingRenders`：关闭不等待/取消/持久化未完成异步 render，\
                  有 pending 时另带 warnings，结束会话将放弃任务且新会话无法恢复旧 renderId",
        scope: Scope::AppSave,
        side_effect: SideEffect::ProjectState,
        params: &[param("saveFirst", "boolean", false, "关闭前先保存").with_default(ParamDefault::Bool(true))],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::IoError,
            ErrorCode::DiskFull,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-004",
        name: "yeban_query_project",
        category: ToolCategory::Query,
        summary: concat!(
            "分页拉取工程稀疏视图（clip_pool 默认只给摘要；全量音符需显式字段 clip_pool.full），防止海量音符撑爆 Agent 上下文",
            "；顶层 `historyCommits` 是工程级提交数，与 `commitModel`（只描述本次调用）分工不同",
            "；entities[] 可用 `sort`（default/name/nameDesc/kind/created）与 `nameQuery`/`entityKind`/`trackKind`/`clipKind` 过滤",
            "；fields 选中的 tracks 映射受 `limit`/`offset` 窗口约束（顶层 tracksPage 回报 total/returned/hasMore/nextOffset），scenes / tempo_map / time_signature_map 及 *_points 同样窗口化（顶层 scenesPage / tempoMapPage / timeSignatureMapPage 报分页），clip_pool/clip_pool.name/clip_pool.usage 摘要映射与 clip_pool.full 受 `clipLimit`/`clipOffset` 约束（clipsPage 回报分页）；无 fields 默认投影有界：tracks 窗口化、clip_pool 摘要缺省最多 50 条，超大 routing_graph/assets/embedded_samples 省略并在 project.omittedFields 列出",
            " stdio 活跃工程每进程独立; 新会话先 yeban_open_project"
        ),
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "limit",
                "integer",
                false,
                "分页大小（entities 与 fields 选中的 tracks 映射共用；缺省 100，上限 1000）",
            ).with_default(ParamDefault::Int(100)),
            param(
                "offset",
                "integer",
                false,
                "分页偏移（entities 与 fields 选中的 tracks 映射共用；缺省 0）",
            ).with_default(ParamDefault::Int(0)),
            param(
                "clipId",
                "string",
                false,
                "Optional clip ULID filter for clip_pool.full.",
            ),
            param(
                "noteLimit",
                "integer",
                false,
                "Max notes returned per clip in clip_pool.full (pagination).",
            ),
            param(
                "noteOffset",
                "integer",
                false,
                "Note offset per clip in clip_pool.full (pagination, default 0).",
            ).with_default(ParamDefault::Int(0)),
            param(
                "compact",
                "boolean",
                false,
                "When true, encodes clip_pool.full notes as compact arrays [start_tick, duration_ticks, pitch, velocity, id] (or 4-tuples when omitNoteIds is true) to minimize payload size.",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "clipOffset",
                "integer",
                false,
                "Clip offset for clip_pool/clip_pool.name/clip_pool.usage summaries and clip_pool.full pagination (default 0).",
            ).with_default(ParamDefault::Int(0)),
            param(
                "clipLimit",
                "integer",
                false,
                "Max clips returned for clip_pool/clip_pool.name/clip_pool.usage summaries and clip_pool.full pagination (summary default cap 50 when omitted).",
            ),
            param(
                "omitNoteIds",
                "boolean",
                false,
                "When true with compact:true, omits note ULIDs to emit 4-tuples [start_tick, duration_ticks, pitch, velocity].",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "noteAfterId",
                "string",
                false,
                "Keyset cursor ULID for clip_pool.full notes; returns notes strictly after this ID.",
            ),
            param(
                "clipAfterId",
                "string",
                false,
                "Keyset cursor ULID for clip_pool.full clips; returns clips strictly after this ID.",
            ),
            param(
                "snapshotRevision",
                "integer",
                false,
                "Expected stateRevision from an earlier read; any mismatch emits a warning (paginationSnapshotChanged while paginating, otherwise snapshotRevisionMismatch) with expectedRevision and actualRevision.",
            ),
            param(
                "sort",
                "string",
                false,
                "entities[] 排序: `default`（缺省组序 tracks→sections→scenes→clips）| `name` | `nameDesc` | `kind` | `created`（ULID 升序）; 其它值 ⇒ `INVALID_PARAMETER_RANGE`。tracks/clip_pool 是 id 键映射, 顺序面即 entities[]（配 entityKind 可得单类有序列表）",
            ).with_default(ParamDefault::Str("default")),
            bounded_param(
                "nameQuery",
                "string",
                false,
                "名称子串过滤（大小写不敏感）: 作用于 entities[] 并修剪 project.tracks/clip_pool 映射; page.total 为过滤后计数",
                None,
                Some(200),
            ),
            param(
                "entityKind",
                "string",
                false,
                "entities kind 过滤: `track` | `section` | `scene` | `clip`; 其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            param(
                "trackKind",
                "string",
                false,
                "轨道 kind 过滤: `Midi` | `Audio` | `AuxReturn` | `Master`; entities 只剩该类轨道, project.tracks 同步修剪; 其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            param(
                "clipKind",
                "string",
                false,
                "片段 kind 过滤: `midi` | `audio`; entities 只剩该类片段, project.clip_pool 同步修剪; 其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            array_param(
                "fields",
                false,
                "字段选择器 (稀疏视图): 元素必须**恰好**是 `items.enum` 里的一个名字 (白名单 = 解析器的 `SELECTORS`; 不在里面 ⇒ `INVALID_FIELD_SELECTOR`, 带 `availableSelectors`)。去重、保序; 缺省 = 有界稀疏顶层视图（tracks 按 `limit`/`offset` 窗口化并在顶层 `tracksPage` 报告分页；`clip_pool` 摘要按 `clipLimit`/`clipOffset` 窗口化且缺省最多 50 条并在顶层 `clipsPage` 报告分页；音频片段摘要含 `gainDb`/`stretchRatio`/`pitchShiftCents`/`reverse`/`pan`/`sendDb` 回读；超大 routing_graph/assets/embedded_samples 省略并列入 `project.omittedFields`；全量音符需显式 `clip_pool.full`）。显式 `tracks`/`tracks.*` 映射同样受 `limit`/`offset` 约束；`scenes` 与 `tempo_map`/`time_signature_map` 及 `*_points` 受 `limit`/`offset` 窗口化（顶层 `scenesPage`/`tempoMapPage`/`timeSignatureMapPage` 报 total/returned/hasMore/nextOffset）；轻量 `clip_pool`/`clip_pool.name`/`clip_pool.usage` 同样受 `clipLimit`/`clipOffset` 约束。`placements.loop` 是 loop 状态 slim selector：只回每条摆放的 `placementId` + `loop{enabled,startTick,endTick}`，按 `limit`/`offset` 分页（嵌套 `project.placements.page` 报 total/returned/hasMore/nextOffset），避免为查 loop 倾倒整棵 `tracks` 树",
                crate::domain::view::selector_items,
            ).with_default(ParamDefault::EmptyList),
        ],
        errors: &[
            ErrorCode::InvalidFieldSelector,
            ErrorCode::InvalidParameterRange,
            ErrorCode::NoActiveProject,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-005",
        name: "yeban_propose_section",
        category: ToolCategory::Edit,
        summary: "在隔离分支 `ai/proposal-{ulid}` 创建章节配器骨架与声部连接 (材料来源: 工程片段池或乐理生成)。本工具没有裸 `seed`：旋律/和声随机性分别由 `melodySeed`/`harmonySeed` 驱动，同参数+同种子可重现（`yeban_open_project` 的 `seed` 是创建内容对象，不是生成种子）",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "sectionName",
                "string",
                true,
                "章节名 (非空; 用于提案分支内的章节标识)",
                None,
                Some(200),
            ),
            enum_bounded_param(
                "stylePreset",
                true,
                "风格预设: 合法值见本参数的 enum 数组（来源 yeban-theory::genre::GenreLibrary::ids，总数口径 = enum 数组长度 = GenreLibrary::ids() 的条目数；未知值仍由领域层 STYLE_NOT_FOUND 给出同源清单）",
                style_preset_enum,
                None,
                Some(200),
            ),
            param(
                "bars",
                "integer",
                true,
                "小节数 (正整数; 越界 → `OUT_OF_RANGE`)",
            ),
            bounded_param("scale", "string", false, "音阶", None, Some(200)),
            param(
                "materialSource",
                "string",
                false,
                "材料来源 [ADR-0016]: \"project\" (缺省) = 从 `clip_pool` 的可用 MIDI 材料装配; \"theory\" = 由 `yeban-theory` 的走向展开 + 声部连接生成 3/4 声部骨架 (空 `clip_pool` 也可用; 给了它就不再读片段池)。其余取值 ⇒ `INVALID_PARAMETER_RANGE`",
            ).with_default(ParamDefault::Str("project")),
            param(
                "progression",
                "string",
                false,
                "自定义走向 (例 \"i-VI-III-VII\"), 只被 `materialSource:\"theory\"` 消费, 在缺省 project 模式显式给它 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`), ⛔ 静默忽略; 缺省 = 该流派登记的首选走向, 无登记时兜底 \"I-V-vi-IV\"。接受两种文本: 罗马数字级数 (在目标调式上展开) 与绝对和弦符号 (例 \"Dm7-G7-Cmaj7\", 符号自带根音/性质、不依赖调式); 整体先罗马、失败再试符号, 混合写法 (\"I-Dm7\") 两边都拒。都失败 ⇒ `INVALID_PARAMETER_RANGE` (带 `romanError`/`symbolError`); 声部连接无可行解 ⇒ 同码 (带 `theoryStep`)",
            ),
            param(
                "includeDrums",
                "boolean",
                false,
                "是否追加鼓组声部 [ADR-0017]: 缺省 false。true = 在段落末尾追加 `\"{sectionName} · Drums\"` 音轨: 鼓点由流派 `GenreRule` 生成, 映射 GM 打击乐键 (底鼓 36 / 军鼓 38 / 踩镲 42 / 吊镲 51), 时值固定 120 tick, 重音取 `velocityMax` 其余取 `velocityMin`, 并直连主总线。两条材料源都支持 (`'project'` 源上 `swingPermille`/`drumBackbeat`/`drumStyle`/`beatGrouping`/`onsetsPerBar`/`drumDensity`/`velocityMin`/`velocityMax` 同样被消费)",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "includeMelody",
                "boolean",
                false,
                "是否追加旋律声部 [ADR-0017]: 缺省 false。true = 在段落末尾追加 `\"{sectionName} · Melody\"` 音轨: 旋律由 `melody_over_chords` 在当前段落展开的 `ChordSpan` 与流派节奏网格上生成, 音域缺省 `48..=84` (`melodyLower`/`melodyUpper` [ADR-0038]), 跳进上界缺省 12 半音 (`melodyMaxLeap` [ADR-0039]), 取音种子缺省由段落 `EntityId` 派生 (`melodySeed` [ADR-0045]), 和弦音取 `velocityMax` 其余取 `velocityMin`, 并直连主总线。`'project'` 源上和声跨度逐小节从材料判出 (判不出 ⇒ `INVALID_PARAMETER_RANGE` 带 `bar`+`hint`), 且要求 `scale` 显式指名",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "drumDensity",
                "string",
                false,
                "鼓点密度档位 [ADR-0028]: 缺省 \"normal\"。\"sparse\" = 只保留流派鼓型里登记为重音 (`accent`) 的击点; 该流派没有登记重音时 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`)。只允许与 `includeDrums:true` 同给, 否则同码 (带 `hint`); 其余取值同码 (带 `accepted`)",
            ).with_default(ParamDefault::Str("normal")),
            param(
                "voiceSubdivision",
                "integer",
                false,
                "和声声部的节奏切分 [ADR-0033]: 单位 = **每个和弦跨度切成几条** (⛔ 不是每小节击点数, 勿与 `onsetsPerBar` 混同)。取值 1..=16, 缺省 1。N>1 时每个 `ChordSpan` 均匀切成 N 条同音高音符 (力度取 `velocityMin` 档), 最后一条吸收余数 ⇒ 总时值守恒。本参数是**整数**; 若要按声部名分别给切分, 请用相邻的 `voiceSubdivisions` (**对象**, 例 `{\"Bass\": 8}`), 勿把对象写进本键。只作用于 `materialSource:\"theory\"` 的和声声部, 只允许与它同给; 否则或越界/非整数 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`/`range`)",
            ).with_default(ParamDefault::Int(1)),
            param(
                "voiceSubdivisions",
                "object",
                false,
                "按声部名给值的切分覆盖表 [ADR-0035]： `{\"Bass\": 8, \"Soprano\": 1}`。本参数必须是对象；全声部同一切分请用 `voiceSubdivision`（整数 1..=16），勿把整数写进本键。单位与 `voiceSubdivision` 一致 (每个和弦跨度切成几条, 1..=16)。组合规则: 列出的声部用表里的值, **没列出的沿用 `voiceSubdivision`** (缺省 1)。键必须是该风格预设的和声声部名 (含 `\"Drums\"`/`\"Melody\"` 在内的非声部名 ⇒ `INVALID_PARAMETER_RANGE` 带 `part`+`allowedParts`, ⛔ 静默忽略); 非整数/越界同码。空对象 `{}` 合法 = 无覆盖。只允许与 `materialSource:\"theory\"` 同给",
            ),
            param(
                "onsetsPerBar",
                "integer",
                false,
                "鼓组与旋律的**每小节**音头数 [ADR-0036]: 单位 = 每小节 (⛔ 与 `voiceSubdivision` 的\"每个和弦跨度\"不是同一个量)。缺省 = 该流派拍号一小节的 16 分格位数 (4/4⇒16, 3/4⇒12, 2/4⇒8, 6/8⇒12, 7/8⇒14)。下界 1; 上界 = 该拍号格位数 (由 `yeban-theory` 判定), 超过 ⇒ `INVALID_PARAMETER_RANGE` (带 `maxOnsetsPerBar`+`hint`, ⛔ 静默夹紧)。只作用于鼓组与旋律, 要求 `includeDrums` 或 `includeMelody` 至少一条为 true",
            ),
            param(
                "velocityMin",
                "integer",
                false,
                "生成音符的力度**下档** [ADR-0037]: 单位 = MIDI velocity。取值 0..=127, 缺省 96。消费点: 和声声部全部音符 + 鼓的非重音 + 旋律的非和弦音。支持条件: `materialSource:\"theory\"` 在场, 或鼓/旋律任一在场 (外部素材自身的力度不被覆盖); 既不走 theory 也无鼓/旋律生成时给键 ⇒ `INVALID_PARAMETER_RANGE`; 越界 ⇒ `INVALID_PARAMETER_RANGE`。与 `velocityMax` 的相对界 (`min <= max`) 同在此判定 (⛔ 不支持反重音)。⛔ 不改音符身份: 音符 id 与不传时逐条对齐",
            ).with_default(ParamDefault::Int(96)),
            param(
                "velocityMax",
                "integer",
                false,
                "生成音符的力度**上档** (重音档) [ADR-0037]: 单位 = MIDI velocity。取值 0..=127, 缺省 112 = 逐字节维持既有输出。消费点: 鼓 `hit.accent==true` 与旋律 `chord_tone==true` (即既有\"重音 112 其余 96\"里的那个 112)。约束与拒绝形状同 `velocityMin` (含 `min <= max`); 与 `velocityMin` 相等 ⇒ 全曲单档 (合法, 不视作错误)",
            ).with_default(ParamDefault::Int(112)),
            param(
                "melodyLower",
                "integer",
                false,
                "旋律声部音高窗口的**下端** [ADR-0038]: 单位 = **MIDI 音高值** (⛔ 不是八度号、⛔ 不是半音偏移)。取值 0..=127, 缺省 48。消费点: 仅旋律生成路径 (`melody_over_chords`); 要求与 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`)。越界同码; 相对界 (`melodyLower <= melodyUpper`) 同在此判定。窗口内没有该调式的音 ⇒ 由 `yeban-theory` 判定并原样转发 (带 `theoryStep:\"melody_over_chords\"`)。⛔ 不筛点、⛔ 不改时值: 只有音高变。跳进上界是另一个键 `melodyMaxLeap` [ADR-0039]",
            ).with_default(ParamDefault::Int(48)),
            param(
                "melodyUpper",
                "integer",
                false,
                "旋律声部音高窗口的**上端** [ADR-0038]: 单位 = MIDI 音高值。取值 0..=127, 缺省 84 (= theory 的 `MELODY_UPPER_BOUND`) ⇒ 逐字节维持既有输出。约束与拒绝形状同 `melodyLower` (含 `melodyLower <= melodyUpper`); 与 `melodyLower` 相等 = 单音音域 (合法: theory 实测把整条旋律压成那一个音高, onset 数不变)",
            ).with_default(ParamDefault::Int(84)),
            param(
                "melodyMaxLeap",
                "integer",
                false,
                "旋律**相邻两音的跳进上界** [ADR-0039]: 单位 = **半音距离** (⛔ 不是 MIDI 音高值、⛔ 不是八度号)。取值 0..=127, 缺省 12。`0` 合法 = 只允许同音反复。消费点与 `melodyLower`/`melodyUpper` 同一个 (只被 `melody_over_chords` 读取), 要求与 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界同码。⛔ 不筛点、⛔ 不改时值: 只有音高变; 窗口里没有满足上界的音阶音时由 `yeban-theory` 判定并原样转发 (带 `theoryStep`)",
            ).with_default(ParamDefault::Int(12)),
            param(
                "melodySeed",
                "integer",
                false,
                "旋律**取音种子** [ADR-0045]: 单位 = 无单位整数 (u64)。同一个数 + 同一组其余参数 ⇒ 同一条旋律 (确定性)。缺省不给 = 沿用由段落 `EntityId` 派生的种子 (**每个段落不同**) ⇒ 契约里不写 `default`/`maximum`。消费点: 仅旋律生成路径, 要求 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 非整数/负数/浮点同码。换种子改的是**音高选择**与随之的力度档 ⇒ 起点/时值/音符 id 逐条不变; 可行性随种子移动, 无解由 `yeban-theory` 判定并原样转发 (带 `theoryStep`), ⛔ 静默放宽或换种子重试",
            ),
            param(
                "harmonySeed",
                "integer",
                false,
                "**和声编排种子** [审计 N3]: 单位 = `u64` 整数。缺省不给 = 走向取流派首选、音阶取 `primary_scale`。给了 = `scale` 缺席时音阶改由种子抽取、走向改由种子抽取 (与 `melodySeed` 同一支\"换个数再来一版\"语义, 消费点不同)。要求 `materialSource:\"theory\"` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); `progression` 显式给了时种子抽的走向无槽位可消费, 同码 (要固定走向就去掉种子, 要换一版就去掉走向)。本键不兼作鼓种子 (theory 的鼓生成没有种子入参)",
            ),
            param(
                "harmonyMaxVoiceJump",
                "integer",
                false,
                "和声声部相邻和弦间的跳进上界 [ADR-0040]：单位 = 半音距离（同声部前后音高差）。取值 0..=127; 缺省不给 = 不覆盖 theory 出厂值 (3/4 声部同为 12)。消费点: 仅和声生成路径 (`voice_leading::realize`, 3 与 4 声部都接线), 只要求与 `materialSource:\"theory\"` 同给。越界 ⇒ `INVALID_PARAMETER_RANGE` (带 `field`+`value`+`range`)。`0` 合法 (和弦不动); 某上界在该进行里可不可行随进行移动, 由 `yeban-theory` 判定并原样转发 (带 `theoryStep`), ⛔ 静默放宽。⛔ 不筛和弦、⛔ 不改时值: 只有和声声部音高变。与 `melodyMaxLeap` 是两个键 (那个管旋律线相邻两音)",
            ).with_default(ParamDefault::Int(12)),
            param(
                "swingPermille",
                "integer",
                false,
                "鼓网格的**摇摆比例** [ADR-0041]: 单位 = **千分比** (每对相邻格位里第二个 onset 向后推移的比例; 500 = 平直不推, 1000 = 推到半个格位)。取值 500..=1000。⛔ 没有固定缺省值: 不给 = 不覆盖该流派登记的摇摆值 (随流派移动) ⇒ 契约里不写 `default`。消费点: 仅鼓轨网格, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界同码。⛔ 不筛点、⛔ 不改音色/力度/时值: 只改 `tick`。与 `onsetsPerBar`、`drumDensity` 是不同的轴",
            ),
            param(
                "drumBackbeat",
                "integer",
                false,
                "鼓的军鼓落点 [ADR-0043]：单位 = 拍序号（第 0 基；打在能被它整除的拍起点上； `1` = 每一拍都打, ⛔ 不是\"不打军鼓\"; 3/4 上 `2` = 第 0、2 拍)。取值 1..=该流派拍号的拍数 (上界随拍号移动 ⇒ 契约里不写 `maximum`/`default`)。缺省不给 = 不覆盖 theory 的派生值。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界由本层先拒 (带 `field`+`value`+`range`)。本键会加/筛击点 (与 `swingPermille` 只推 tick 不同)。该落点在此拍号下产不产得出鼓点由 `yeban-theory` 判定并原样转发 (带 `theoryStep`)",
            ),
            param(
                "drumStyle",
                "string",
                false,
                "鼓的**底鼓口径** [ADR-0044]: 单位 = 档位名 (⛔ 数字、⛔ 枚举下标)。`\"metric\"` = 底鼓落在**组起点**; `\"four-on-the-floor\"` = 底鼓落在**每一个拍的起点**。候选 = theory 的 `DrumStyle` 词表 (契约 `enum` 与错误载荷 `accepted` 同源生成)。⛔ 没有固定缺省值: 不给 = 不覆盖该流派登记的口径 ⇒ 契约里不写 `default`。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 未知取值同码 (带 `accepted`), ⛔ 静默降级成 `metric`。本键只动底鼓。与 `drumBackbeat`/`swingPermille`/`onsetsPerBar`/`drumDensity` 是不同的轴",
            ),
            array_param_extra(
                "beatGrouping",
                false,
                "鼓网格的拍内分组 [ADR-0046]：单位 = 拍数序列，逐项 = 该组拍数（非 tick、非 \"每小节打几下\"); item = 正整数。缺省不给 = 不覆盖拍号自身的度量层级 ⇒ 契约里不写 `default`。合法形状随拍号移动: 逐项 >= 1 且总和 == 该拍号的拍数 (4/4 ⇒ `[4]`/`[2,2]`/`[1,1,1,1]`), 唯一判者是 theory 的 `BeatGrouping::new` ⇒ 契约里不写 `maximum`; 不合法 ⇒ `INVALID_PARAMETER_RANGE` (带 `field`+`value`+`beatsPerBar`), ⛔ 夹紧、⛔ 静默降级。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给。本键改分派与重量 (组起点决定底鼓与吊镲落点、重音档跟着变), ⛔ 不改网格",
                crate::tools::beat_grouping_items,
                crate::tools::beat_grouping_extra_schema,
            ),
            array_param(
                "materialClipIds",
                false,
                "**指名材料表**: 单位 = 片段池条目身份数组 (ULID 字符串, 第 `i` 项喂第 `i` 个声部); item = 实体身份字符串。缺省不给 = 可用材料按 `clip_pool` 顺序轮询分配。长度必须**恰等于**该流派的**和声**声部数 (3 或 4); 每一项必须在 `clip_pool` 里存在且是可用 MIDI 材料 (至少一个音符), 重复项允许。只允许与 `materialSource:\"project\"` (或缺省) 同给, 与 `progression`/`melodySeed` 等 theory 键互斥 (同给必有一边被静默忽略 ⇒ 响亮拒)。长度不符 ⇒ `INVALID_PARAMETER_RANGE`; 条目不存在或不是可用材料 ⇒ `CLIP_NOT_FOUND`",
                crate::tools::entity_id_items,
            ),
            array_param(
                "partTracks",
                false,
                "**复用既有音轨**: 单位 = 音轨身份数组 (ULID 字符串, 第 `i` 项是第 `i` 个声部的目标音轨); item = 实体身份字符串。缺省不给 = 每个声部新开一条确定性派生轨。长度必须**恰等于**声部总数 (含 `includeDrums`/`includeMelody` 追加的声部); 每一项必须在 `project.tracks` 里存在且是 `TrackKind::Midi`; **不允许重复项**。复用的轨不改名不改电平, 路由按现状补齐 (缺节点/缺边才补)。长度不符/重复 ⇒ `INVALID_PARAMETER_RANGE`; 轨不存在或不是 MIDI 轨 ⇒ `TRACK_NOT_FOUND`。与 `materialClipIds` 正交, 与 `materialSource` 两条路径都可同给",
                crate::tools::entity_id_items,
            ),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\"merge proposal {id}\"`",
                None,
                Some(2000),
            ),
            param("dryRun", "boolean", false, "只读模拟校验").with_default(ParamDefault::Bool(false)),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[ErrorCode::StyleNotFound, ErrorCode::CycleDetected],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-006",
        name: "yeban_edit_notes",
        category: ToolCategory::Edit,
        summary: "**本调用永远写入隔离提案分支，必须 `yeban_merge_proposal` 才落到 main**（缺省只建提案；`autoMerge:true` 时本次内合并）。易错点：效果器参数名拼错（编辑距离 ≤ 2）解析期 `INVALID_PARAMETER_RANGE`（`unknownEffectParam`，带最近邻建议）；更远的未知名字接受但不生效，逐条报 `data.warnings[]`。`insertDevice` 装到无可发声源轨时另报 `deviceOnSilentTrack`；`InternalEffect` 零已识别参数（名字只是标签）报 `internalEffectNoArmingParams`，`InternalInstrument` 落非 MIDI 轨（插入与 `setParam`）报 `internalInstrumentOnNonMidiTrack`，单台 `device.params` 上限 512 条（超限 `deviceParamsTooMany` 整批拒绝）。内置音色走 `insertDevice` + `device.kind:\"InternalInstrument\"；鼓机五个 `*_note` 只写一部分 ⇒ `INVALID_PARAMETER_RANGE`（`incompleteDrumNoteMap`）。【G5 音色发现性（ADR-0027 D4）】波形下标：`osc1_wave`/`osc2_wave` 取 `ENGINE_WAVE_RECIPES` 下标，0=hollow、1=organ、2=vocal、3=metallic、4=glass、5=sine、6=saw、7=square、8=triangle。引擎消费名（`CONSUMED_INSTRUMENT_PARAMS`，37 个）：cutoff_hz、cutoff、resonance、res、drive、osc1_wave、osc2_wave、osc1_level、osc1_detune_cents、osc2_level、osc2_detune_cents、attack_s、decay_s、sustain、release_s、lfo_wave、lfo_rate_hz、lfo_depth、lfo_target、filter_env_attack_s、filter_env_decay_s、filter_env_sustain、filter_env_release_s、filter_env_depth（写入校验：osc1/2_level 0..=1；osc1/2_detune_cents ±4800；osc1/2_wave 整数 0..=8；lfo_wave 整数 0..=3；lfo_rate_hz 0..=100；lfo_depth 0..=1200；lfo_target 整数 0=Pitch/1=Amplitude/2=Cutoff；包络时间 0..=60s；sustain 0..=1；filter_env_depth 0..=4 八度；越界/非整数枚举 ⇒ `deviceParamOutOfRange`）；模态乐器（识别键 `modal_model`，0 弦 / 1 梁 / 2 膜 / 3 板）：modal_model、modal_excitation、modal_damping、modal_damping_slope、modal_stiffness、modal_mix、modal_aspect、modal_excitation_x、modal_excitation_y、modal_pickup_x、modal_pickup_y、modal_coupling、modal_coupling_ratio；耦合物理建模西方引擎（识别键 `modal_preset` 整数 0..=7）：modal_preset、modal_morph_target、modal_morph（0..=1）、timbre_brightness/timbre_warmth/timbre_hardness/timbre_decay（-1..=1）；耦合物理建模民乐/唐乐（识别键 `folk_preset` 整数 0..=38）：folk_preset、folk_morph_target、folk_morph（0..=1）、folk_brightness/folk_warmth/folk_expressiveness/folk_air_rosin（-1..=1）。鼓组键名（`consumes_drum_param`）：5 个必备 `*_note`（kick_note、snare_note、closed_hat_note、open_hat_note、clap_note）+ 9 个可选扩展键（rim_note、tom_low_note、tom_mid_note、tom_high_note、crash_note、ride_note、cowbell_note、shaker_note、bass808_note）与 kit 旋钮。非采样器轨上引擎已消费的音色参数编辑**不再**报 `deviceChainDsp`（采样器轨仍按 D3 注册；外部设备宿主例外见 ADR-0069/T-FIX-417）。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "音轨 EntityId (26 字符 ULID); **按 `ops[].kind` 条件必需**: 批内每条自带 `ops[].trackId`、或为 `removeTrack`/`addTrack`/`duplicateTrack`/路由级形态 (寻址在 `nodeId`/`edgeId`) 时顶层可省略；`setParam`/`setTrackMute`/`setTrackSolo`/`setTrackPolarity`/`setTrackDelay`/`setTrackTune`/`insertDevice`/`removeDevice` 可用 `ops[].trackId` 逐条点名, 省缺回退顶层；`setTrackName`/`setTrackColor` 的 `ops[].trackId` 必填。需要而缺 ⇒ `INVALID_PARAMETER_RANGE` (`reason: \"trackIdRequired\"`): 设备形态点名 `ops[i].trackId`; 其余点名顶层 `trackId`、`requiredByKinds` 与 `opIndex`。顶层与逐条不一致时以逐条为准；⭐ T-FIX-563：顶层也可用 `trackName` / `trackIndex`（与 `trackId` 三选一或并存，并存必须同一条轨；解析出的身份回显在 `data.resolvedIds.trackId`）。`addTrack` 的逐条 `trackId` 可省略，派生值见 `data.createdTrackIds`；显式身份重复时返回 `CONFLICT`。",
            ),
            param(
                "clipId",
                "string",
                false,
                "片段 EntityId; **按 `ops[].kind` 条件必需**: 只有读它的形态需要 —— 音符形态 (清单以 `domain::notes::ENVELOPE_CLIP_KINDS` 为准)、池级 `removeClip`, 以及 `placement` 在场 / `create:true` 时（批量 move/remove、delta 或纯跨轨 move 的 `placement` 按全工程唯一 placementId 定位，除外）。其余形态不读它: 省略即可, 给了也忽略。需要而缺 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"clipIdRequired\"`, 带 `requiredByKinds`)。逐 kind 口径见 `ops.items` 各分支的 `x-envelope.clipId`。`create:true` 时它是**将要新建的**片段身份 (池里已有 ⇒ `CONFLICT`)；省略 (含显式 `null`) ⇒ 服务端按 (`trackId`, 音符内容) 确定性派生, 新身份经 `willCreate.clipPoolEntries[].id` 回传。内容相同的再次创建命中同一身份而 `CONFLICT` —— 要建第二份请显式给 `clipId`；⭐ T-FIX-563：`create:false` 时也可用 `clipName` 按名寻址（与 `clipId` 二选一或并存，并存必须指向同一片段；名字不存在/同名多片段/空串都响亮拒绝，不猜；解析出的身份回显在 `data.resolvedIds.clipId`）；省略 (含显式 `null`) ⇒ 服务端按 (`trackId`, 音符内容) 确定性派生 (`domain::notes::mint_create_clip_id`)，新身份经回执 `willCreate.clipPoolEntries[].id` 回传；同请求 dryRun 预览与真调用同一身份。",
            ),
            array_param(
                "ops",
                true,
                "操作列表 (NoteOp 数组): 逐 `kind` 的形状、必填键与封闭性见本参数 `items` 的 `oneOf` 分支; `insertDevice` 的效果器参数名/单位/值域见该分支的 `device.params.items`。封闭形态上多余的键一律 `INVALID_PARAMETER_RANGE` (⛔ 静默丢弃)。顶层 `clipId` 只在读它的形态上必需 (见 `clipId` 参数)。批量加音: `addChord` 一次写一个和弦 (`notes` 各音共享起点，起点不齐 ⇒ `chordStartTickMismatch`，`data.opIndex` 点名第几组)，`addNotes` 一次写一批音符 (各音起点独立); 两者都展开成 per-note 的 `add`，折算 tick 在回执 `data.addedNotes` 回显。最小示例: `[{\"kind\":\"add\",\"note\":{\"startTick\":0,\"pitch\":60,\"durationTicks\":480}}]` ⭐ 身份口径：`sceneId` 仍由调用方给出；`clipId`（`create:true` 省略时）与 `deviceId`（`insertDevice` 省略时）可由服务端派生，派生值分别经 `willCreate.clipPoolEntries[].id` 与 `insertedDeviceIds` 回传。⭐ 批量上限（T-FIX-2020312）：传输层单请求上限 1048576 字节（1 MiB，stdio 单行 / HTTP 请求体），整条序列化请求须在其内，超限整批拒绝、无部分施加。安全分块：每调用 ≤4096 条普通 move/add 类 op、请求行控制在 ~512KiB 内，载荷大的 op（长文本/大 params）再减小；分块即多次调用，每块各自建提案/提交，autoMerge 时逐块合并。⭐ 时间轴波纹：`{\"kind\":\"insertTime\",\"atTick\":…,\"deltaTicks\":…}` 一次调用原子平移 atTick 及之后的 placements、sections、automation 点、tempo/拍号映射点、歌词行、标记与和弦标注（单提交、撤销一步还原；跨界 section 尾部同步并在 warnings 报告；越界/重叠整批拒绝）。",
                crate::op_schema::ops_items,
            ),
            param(
                "create",
                "boolean",
                false,
                "新建 MIDI 片段池条目（`clipId` 可省，省略时确定性派生；缺省 false = 编辑已有片段）。`create:true` 时 `ops` 允许 `add`/`addNotes`/`addChord` (批量加音展开为 per-note add；空批拒绝)、纯音轨元数据 `setTrackName`/`setTrackColor` 与不依赖片段内容的音轨级 `setParam` (`TrackVolume`/`TrackPan`；`DeviceParam` ⇒ 拒绝) —— 与 `Op::AddClip` 同批原子施加；身份已存在 ⇒ `CONFLICT`，其他 kind ⇒ `INVALID_PARAMETER_RANGE`；指向不存在的轨 ⇒ 整批拒绝。可与 `placement` 同给。示例: `ops:[{\"kind\":\"add\",\"note\":{\"startTick\":0,\"pitch\":60,\"durationTicks\":480}}]` —— 音符必须包在 `{kind:\"add\", note:{...}}` 里; 裸音符对象会被拒绝（`bareNoteNeedsAddWrapper`）",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "clipName",
                "string",
                false,
                "`create:true` 时的片段名 (缺省时为 `Clip`; 只是给人看的标签, 不参与身份; 显式给名与 `setClipName` 同守卫：空/纯空白/含控制或零宽字符 ⇒ `parameterMustBeNonEmpty` 响亮拒绝、超 200 码点 ⇒ `nameTooLong`，不静默改名)。`create:false` 时是**按名寻址**（与 `clipId` 二选一；并存必须指向同一片段，不一致响亮拒绝；名字不存在时响亮报错；同名多条片段时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.clipId` 回显解析出的身份",
                None,
                Some(crate::domain::notes::MAX_DISPLAY_NAME_CHARS),
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(crate::domain::notes::MAX_DISPLAY_NAME_CHARS),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            aliased_integer_param(
                crate::domain::notes::EXPECTED_REVISION_PARAM,
                false,
                "可选乐观并发护栏（兼容别名 `snapshotRevision`）：先经 `yeban_query_project` 读取 `data.snapshotRevision`，修改前传入同一值。若期间工程已变化（陈旧读），本次调用在规划前以 `CONFLICT` / `reason:\"revisionMismatch\"` 响亮拒绝，`data` 回显 `expectedRevision`、`actualRevision`、`snapshotRevision` 且 `proposedWriteDiscarded:true`，工程不变；重新读取最新状态并重算 ops 后重试。省略 = 不校验版本号。",
                &["snapshotRevision"],
            ),
            schema_param(
                "placement",
                "object",
                false,
                "摆放编辑，`kind` 缺省 `add`：`add` 把 `clipId` 摆到 `trackId`（`placement.trackId?` 与顶层不一致 ⇒ `INVALID_PARAMETER_RANGE`/`placementTrackIdMismatch`；省略用顶层）。键：`startTick?`(0)、`durationTicks?`(缺省片段长度，推不出必填)、`placementId?`(确定性派生；派生 id 已被其他内容占用时自动铸新 id，显式 id 冲突仍响亮拒绝)、`muted?`/`loopEnabled?`(false)、`loopStartTick?`/`loopEndTick?`、`fadeInTicks?`/`fadeOutTicks?`(仅音频，MIDI 拒绝，和≤`durationTicks`)。`move`={kind,placementId,startTick}（或批量 `{kind,placementIds,deltaTick}`：整组原子校验、任一 id 无效整批点名拒绝、一个提交，可省略 `clipId`/`trackId`；任一形态加目标 `trackId` 即跨轨移动，纯跨轨可省 `startTick`/`deltaTick` 起点不变，目标轨不存在/非内容轨整批拒绝）；`swap`={kind,placementId,otherPlacementId} 一次互换两条已有摆放的位置（起点+所在轨，无需临时槽）；`remove`={kind,placementId}（或批量 `{kind,placementIds}`：整批原子、任一 id 无效整批拒绝且 `stateChanged:false`、一步 undo 整批恢复，可省略 `clipId`/`trackId`）；`sourceStart`={kind,placementId,sourceStartSamples} 只改音频素材内起点；`resize`={kind,placementId,durationTicks} 改时长（0/淡化越界/不存在⇒拒绝且不变）。已有摆放编辑按全工程唯一 `placementId` 定位（共享 clip 多轨摆放可省略顶层 `trackId`）；若同时给顶层 `trackId` 必须指向该摆放实际所在轨（否则 `placementNotFound` 并回显 `actualTrackId`）。同轨摆放区间重叠（`add`/`move`/`swap`/`resize`）允许但回执 `warnings` 明示 `placementOverlap`（`sameStart` 标出同 start），不静默。多余键⇒`INVALID_PARAMETER_RANGE`；move/swap/remove 的 `clipId` 须等于引用片段（`placementClipMismatch`）；全工程无摆放⇒`ENTITY_NOT_FOUND`；与 `create:true` 同给只能 `add`。批量 move/remove 成功回执带 `placementResults` 逐项披露（placementId/success/action、受影响 cue 的 cueNumber/cueName、重叠冲突 overlaps[].otherPlacementId；至多 8 条，`placementResultCount` 为总数、`placementResultsTruncated` 标截断，structuredContent 同步带），不得只看聚合计数与 warningCodes。",
                crate::op_schema::placement_schema,
            ),
            bounded_param(
                "idempotencyKey",
                "string",
                false,
                "幂等重放键: 同键同参第二次调用返回 `{\"replayed\":true,\"applied\":false,\"currentState\":…,\"response\":…}` 信封 (契约 `definitions.ReplayedToolResponse`)，中间有其它编辑也不作废、不重复执行；若首次执行后模型又被改过（含 undo/redo）另标 `stateChangedSinceFirstExecution:true` 并在 data/structuredContent/文本摘要披露实际状态，不把旧编辑回执当普通新成功；空串与纯空白响亮拒绝",
                Some(1),
                Some(256),
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\"merge proposal {id}\"`",
                None,
                Some(2000),
            ),
            bounded_param(
                "gestureId",
                "string",
                false,
                "拖拽手势身份（T-FIX-2020313）：与 `gesturePhase` 同给且须 `autoMerge:true`。同 id 的多步 move 只预览施加、不写历史，end 时合成一次提案+合并提交（一步撤销整段拖拽），cancel 回滚全部预览。手势期间其它写调用（含保存）响亮拒绝，只读查询/渲染可看预览",
                None,
                Some(200),
            ),
            param(
                "gesturePhase",
                "string",
                false,
                "手势阶段：`move`（带非空 ops 或 placement move，预览累积）/ `end`（可带最后一步 ops/placement 或空 ops，一次记账；净位移为零不写历史）/ `cancel`（不带 ops/placement，回滚预览）",
            ),
        ],
        errors: &[
            ErrorCode::ClipNotFound,
            ErrorCode::OutOfRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-007",
        name: "yeban_set_macro",
        category: ToolCategory::Edit,
        summary: "调节乐器宏旋钮, 触发级联平滑自动化展开",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "音轨 EntityId (26 字符 ULID); 音轨不存在 ⇒ `TRACK_NOT_FOUND`；⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址（三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            param(
                "macroIndex",
                "integer",
                true,
                "宏索引 (整数; 须落在该轨宏数组内, 越界 ⇒ `INDEX_OUT_OF_BOUNDS`)",
            ),
            param(
                "value",
                "number",
                true,
                "目标宏值 (宏位置, 值域 0..=1; 越界由模型层拒绝)",
            ),
            schema_param(
                "mappings",
                "array|null",
                false,
                "整体替换该宏的映射列表: 每项 = {\"target\": <AutomationTarget 同形载荷>, \"depth\": <目标单位振幅>}，target 各变体的字段形状与必填项见本参数 `items` 子 schema (字段名 snake_case，如 {\"SendGain\":{\"track_id\":\"…\",\"edge_id\":\"…\"}})。提供时在值调整的级联展开之后追加 `Op::SetMacroMappings` (old = 文档现值, 陈旧载荷在模型层逐项相等校验; 空数组 = 清空全部映射); 缺省 / null = 不动映射",
                ToolSpec::macro_mappings_schema,
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\"merge proposal {id}\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[ErrorCode::TrackNotFound, ErrorCode::IndexOutOfBounds],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-008",
        name: "yeban_render_master",
        category: ToolCategory::Edit,
        summary: "离线导出 WAV 并返回哈希与路径 (多线程，逐字节相同)。响应带 `data.clippedSamples`/`data.truePeakDbtp`/`data.headroomDb` 实测读数。削波时 `data.warnings[]` 恰好一条 `code:\"exportClipping\"` (带 `suggestedTrimDb` 与最响的源); 可闻轨上音频片段引用的资产在工程索引里有、会话 CAS 池里没有字节时，另由一条 `code:\"missingAudioAssets\"` 逐片段点名 (`hash` / `track` / `clip` / `placement` / `originalPath`, ⛔ 不自动修且渲染前以 IO_ERROR/missingAudioAssetsBlocked 拒绝写出部分母带); 可闻却 `peak == 0.0` 的源由一条 `code:\"silentSources\"` 点名; 被渲染跳过的侧链边由一条 `code:\"sidechainEdgeSkipped\"` 逐条点名 (`edges[]` 含 `edge`/`source`/`dest`/`reason`, ⛔ 只报告不改渲染); 鼓机键位没写全的设备由一条 `code:\"incompleteDrumNoteMap\"` 点名; 都不出现时 `warnings` 为空数组。⛔ 读数与预警不自动改增益; 默认 `normalize:false` / `targetLufs:null` / `masteringClipper:null`, 唯一会改增益的是显式 `targetLufs`。逐源峰值见 `data.sources[]`；`data.peak` 为归一化前/后浮点峰值（非文件峰值）。可选 `frames`/`durationSeconds` 指定总长度, `startTick`/`endTick` 圈定部分渲染区间, `contributions:true` 附逐轨贡献读数。`outputs:[{path,startTick?,endTick?}]` 批量多集导出（最多 64 项）：按序逐项排队渲染并逐项给 `{index,path,bytes,durationMs,success,reason?}` 结果，子项路径非法整批预检拒绝零落盘，其余一项失败不吞其余项、整体如实失败；空/超限/重复 path/越界区间响亮拒绝；已存在目标默认拒绝覆盖并逐项披露。`data.automation.tracks` 缺省按 `automationDetail:\"summary\"` 仅保留未成功应用的 lanes 并折叠已应用逐轨详情（`detailHint` 写明如何以 `automationDetail:\"full\"` 取全量）。`sampleRate` 缺省 = 工程采样率",

        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: RENDER_MASTER_PARAMS,
        errors: &[ErrorCode::RenderFailed, ErrorCode::Busy],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-009",
        name: "yeban_merge_proposal",
        category: ToolCategory::Edit,
        summary: "将审查通过的 AI 提案分支以原子 `Op::Batch` 合并至主分支并广播重绘；**合并只改活跃工程内存态，不等于落盘**——回执的 `persisted` 给出真话，`false` 时必须按 `nextStep` 调用 `yeban_save_project` 再结束会话",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "proposalId",
                "string",
                true,
                "提案分支 EntityId（26 字符 ULID）；无活跃工程 ⇒ `NO_ACTIVE_PROJECT`；提案不存在 ⇒ `PROPOSAL_NOT_FOUND`。",
                None,
                Some(26),
            ),
            bounded_param(
                "commitMessage",
                "string",
                false,
                "合并提交信息; 缺省 = `\"merge proposal {proposalId}\"` [ADR-0029] (建议显式书写, 但不再必填 —— 代码口径 `plan_merge` 本来就接受缺省)",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::ProposalNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-010",
        name: "yeban_reject_proposal",
        category: ToolCategory::Edit,
        summary: "拒绝并归档指定提案分支, 释放无用内存快照",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "proposalId",
                "string",
                true,
                "提案分支 EntityId（26 字符 ULID）；无活跃工程 ⇒ `NO_ACTIVE_PROJECT`；提案不存在 ⇒ `PROPOSAL_NOT_FOUND`。",
                None,
                Some(26),
            ),
            bounded_param(
                "reason",
                "string",
                true,
                "拒绝原因 (非空; 写入归档记录)",
                None,
                Some(1000),
            ),
        ],
        errors: &[ErrorCode::NoActiveProject, ErrorCode::ProposalNotFound],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-UNDO",
        name: "yeban_undo",
        category: ToolCategory::Edit,
        summary: "撤销最近 N 步领域操作 (默认 1; 一次提交算一步, 与 UI 的 Cmd+Z 同一实现)",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[param(
            "steps",
            "integer",
            false,
            "撤销步数 (默认 1; 一次提交算一步)",
        ).with_default(ParamDefault::Int(1))],
        errors: &[
            ErrorCode::IndexOutOfBounds,
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-REDO",
        name: "yeban_redo",
        category: ToolCategory::Edit,
        summary: "重做最近 N 步被撤销的领域操作 (默认 1; 与 UI 的 Cmd+Shift+Z 同一实现)",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[param("steps", "integer", false, "重做步数 (默认 1)").with_default(ParamDefault::Int(1))],
        errors: &[
            ErrorCode::IndexOutOfBounds,
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-AUTOMATION",
        name: "yeban_edit_automation",
        category: ToolCategory::Edit,
        summary: "读某条自动化泳道的点与值（唯一求值入口）并写入一个点（Op，可逆）。给 `point` 时**本调用直接提交**到当前文档（`OpOrigin::McpEdit`）：⛔ 不创建提案、没有 `proposalId`、不需要 `yeban_merge_proposal`；成功响应 `data.applied` 为 `true`。冻结轨拒绝一切自动化写入（所有 lane 一致，`CONFLICT` + `reason:\"trackFrozen\"` + 解冻 nextStep，未写入任何点；只读仍可），须先 `yeban_unfreeze_track`。遮蔽：有自动化值时用自动化值，静态值被遮蔽（不叠加）；无自动化值时退回静态值。工程文件里泳道 `points` 是「点 id → 点对象」的对象映射（⛔ 不是数组）；本工具的读响应把点报成 `lane.points[]` 数组。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId (26 字符 ULID)（⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址，见同名参数；三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            param(
                "lane",
                "string",
                true,
                "自动化目标变体名: TrackVolume | TrackPan | SendGain | DeviceParam | Macro | MidiCc (与 project.json 同一份词汇表; 不接受别名)。固有值域: `TrackVolume`/`SendGain` 为 [-60, +24] dB, `TrackPan` 为 [-1, 1], `Macro` 为 [0, 1], `MidiCc` 点值为 0..=127; `DeviceParam` 无固有值域 (由目标设备参数自身决定)",
            ),
            param("edgeId", "string", false, "SendGain 必需: 路由边 EntityId"),
            param(
                "controller",
                "integer",
                false,
                "MidiCc 必需: MIDI 控制器号 0..=127 (128..=255 由模型对账拒绝, >255 形状拒绝); 点值域为 0..=127",
            ),
            param(
                "channel",
                "integer",
                false,
                "MidiCc 可选: MIDI 通道 0..=15 (缺省沿用本轨通道; 越界 invalidMidiChannel 拒绝)",
            ),
            param(
                "slotIndex",
                "integer",
                false,
                "DeviceParam: 设备链插槽下标 (默认 0)",
            ).with_default(ParamDefault::Int(0)),
            param(
                "paramIndex",
                "integer",
                false,
                "DeviceParam: 参数下标 (默认 0)",
            ).with_default(ParamDefault::Int(0)),
            bounded_param(
                "paramName",
                "string",
                false,
                "DeviceParam: 按参数名寻址 (与 paramIndex 二选一或并存; 并存必须指向同一个参数, 不一致响亮拒绝; 名字不存在时报错并列出该设备可用名全集)。落盘目标仍是下标形态; 成功响应以 resolvedParamName 回显落点规范名",
                None,
                Some(200),
            ),
            param("macroIndex", "integer", false, "Macro: 宏下标 (默认 0)").with_default(ParamDefault::Int(0)),
            schema_param(
                "ticks",
                "array",
                false,
                "要读取自动化值的 tick 列表 (保持给定顺序; 最多 256 个)",
                ToolSpec::automation_ticks_schema,
            ),
            schema_param(
                "point",
                "object",
                false,
                "要写入的一个点 {tick, value, curve?}; curve 只认 Linear | Exponential | Logarithmic | SCurve | Hold | Step (与模型 CurveType 同一份词汇表, 不接受别名；Hold 保持起点值到下一节点、Step 在起点立即跳到终点值), 省略时按 Linear; 不给 point / points = 只读调用 (一位都不改)",
                ToolSpec::automation_point_schema,
            ),
            schema_param(
                "points",
                "array",
                false,
                "Batch array of automation points [{tick, value, curve?, pointId?}, ...]; mutually exclusive with point. Committed atomically as one commit. `curve` 只认 Linear | Exponential | Logarithmic | SCurve | Hold | Step（Hold 保持起点值到下一节点、Step 在起点立即跳到终点值；省略沿用已有点曲线或按 Linear）。同批重复 tick 会整批拒绝（不做 last-wins 覆盖）；points 非 tick 升序也会整批拒绝（pointsNotSortedInBatch，不静默重排）。",
                || {
                    serde_json::json!({
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 10000,
                            "items": {
                                "type": "object",
                                "required": ["tick", "value"],
                                "properties": {
                                    "tick": { "type": "integer", "minimum": 0, "maximum": yeban_model::project::MAX_TIMELINE_TICK },
                                    "value": {
                        "type": "number",
                        "description": "dB[-60,24]|Pan[-1,1]|Macro[0,1]|CC[0,127]"
                    },
                                    "curve": { "type": "string", "description": "曲线语义: Hold 保持起点值到下一节点（零阶保持）；Step 在起点立即跳到终点值；仅接受上述规范名。", "enum": ["Linear", "Exponential", "Logarithmic", "SCurve", "Hold", "Step"] },
                                    "pointId": { "type": "string" }
                                }
                            }
                        })
                },
            ),
            schema_param(
                "pointsOffset",
                "integer",
                false,
                "响应 lane.points / writtenPoints 分页起点（缺省 0；与 pointsLimit 配合可全量枚举 >64 点）",
                points_offset_extra_schema,
            ).with_default(ParamDefault::Int(0)),
            schema_param(
                "pointsLimit",
                "integer",
                false,
                "响应 lane.points / writtenPoints 分页窗口大小（缺省 64，范围 1..=10000；截断时 warnings 给 nextPointsOffset）",
                points_limit_extra_schema,
            ).with_default(ParamDefault::Int(64)),
            param(
                "pointId",
                "string",
                false,
                "点的显式 EntityId; 也可放在 `point.pointId`（二者同时给必须一致）；缺省由 (目标, tick) 确定性派生 (同一 tick 重复写 = 更新同一点)",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::TrackNotFound,
            ErrorCode::EntityNotFound,
            ErrorCode::IndexOutOfBounds,
            ErrorCode::OutOfRange,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ENGINE-STATE",
        name: "yeban_query_engine_state",
        category: ToolCategory::Query,
        summary: "查询某轨的设备链与引擎/会话读数 (采样率/缓冲/走带位置/是否播放 + 宿主注入的响度读数)。形态 A 的宿主每跳把引擎 `TransportReading` 的 `isPlaying`/`playheadTicks` 注入同一个会话 ⇒ `session` 段是**现行走带**；暂停 = `isPlaying=false` 且**位置保留**（模型/UI 没有独立 `paused` 档，⛔ 不编造）。有未合并提案时顶层附 `pendingProposals {count, proposalIds(有界), persisted, note}`（含 delta/transportOnly 瘦身形态；无提案时缺席，主分支状态未被提案改变）。形态 B（独立 stdio 进程）无宿主引擎: 引擎读数如实回 `null`, `bufferSource`/`pdcSource`/`sceneLaunchesAppliedSource` 等来源标记回 `\"unavailable\"`, `session` 只反映该进程自己的内存会话（冷启动 `stopped`/`0`） (⛔ 不静默编造读数)",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "要展开设备链的音轨 EntityId; 缺省只报引擎与会话读数",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "Target track name (alternative to trackId / trackIndex)",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "Target track 0-based index (alternative to trackId / trackName)",
            ),
            param(
                "since",
                "integer",
                false,
                "读数游标 (取上一次响应的 engine.readingsRevision): 给了就回瘦身 delta (走带子集 + 修订号大于它的新读数, 无变化回 unchanged:true, 百字符级, 不带 gainStaging 等工程侧段; 工程侧段是否变了看 stateRevision 与上次全量比对); 未来游标或游标超出保留窗口时回全量快照并标 agedOut/cursorReset + hint, 不静默冒充增量; 缺省 = 全量快照",
            ),
            param(
                "transportOnly",
                "boolean",
                false,
                "只查走带/播放头 (session 走带子集 + engine.readingsRevision + stateRevision, 百字符级), 播放头高频轮询用; 不能与 trackId/trackName/trackIndex 同给; 与 since 同给时回 delta 并标 transportOnly",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[ErrorCode::NoActiveProject, ErrorCode::TrackNotFound],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-IMPORT-AUDIO",
        name: "yeban_import_audio",
        category: ToolCategory::Edit,
        summary: "把会话资产池里的哈希或磁盘音频文件登记成 clip_pool 音频条目, 并在**同一个 Op::Batch** 里用 Op::SetAsset 声明工程 assets 索引 (许可/原路径/字节数, 由 yeban-decode 的 asset_index 产出); 给了 trackId 就在同一次调用里摆放 (Op::AddClipPlacement)。缺失资产原位重链: 给 relinkMissingAssetHash (缺失哈希) + path (原文件新位置), 服务端校验文件 SHA-256 相等后补池并更新索引 originalPath, 不新增 clip, name/license 可省略; 哈希不符响亮拒绝 (relinkHashMismatch, stateChanged:false)。普通池内导入的文件若与缺失资产同哈希, 自动走同一重链 (data.relink.mode=implicitSameHash) 而非新增重复 clip; 导入后仍有缺失时响应带 missingAssetsRemain 警告与 missingAudioAssets 清单",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "name",
                "string",
                true,
                "片段显示名 (非空, minLength 1)",
                Some(1),
                None,
            ),
            param(
                "assetHash",
                "string",
                false,
                "已在会话 CAS 池 (assets/{sha256}) 里的资产哈希; 与 `path` 恰好给一个",
            ),
            bounded_param(
                "path",
                "string",
                false,
                "磁盘音频文件路径 (WAV/FLAC/OGG); 与 `assetHash` 恰好给一个",
                None,
                Some(1024),
            ),
            bounded_param(
                "license",
                "string",
                true,
                "资产许可标识 (非空, 逐条可查); 必须在白名单里 \
                 (现读 assets/samples/manifest.json 的 licence_whitelist)， \
                 否则结构化拒绝 (licenseNotAllowed); 清单读不到也拒绝 \
                 (licenseWhitelistUnavailable, ⛔ 绝不放行)",
                Some(1),
                None,
            ),
            param(
                "relinkMissingAssetHash",
                "string",
                false,
                "缺失资产重链: 工程缺失音频资产的 SHA-256 (取自打开/保存响应的 missingAudioAssets[].asset); 必须与 `path` 同给且文件字节哈希须与之相等, 相等则原位补池重链 (不新增 clip, missing 归零可保存), 不符响亮拒绝且不改状态。重链形态下 `name`/`license` 可省略 (保留既有 clip 名与索引许可), 且不得给 assetHash/trackId/clipId/gainDb/摆放参数",
            ),
            param("gainDb", "number", false, "片段增益 (dB); 默认 0.0").with_default(ParamDefault::Float(0.0)),
            param(
                "clipId",
                "string",
                false,
                "片段的显式 EntityId; 缺省由 (来源, 名字, 增益) 确定性派生",
            ),
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId (26 字符 ULID); 给了就摆放, 不给就只登记 (片段在母带里不会出现)",
            ),
            param(
                "startTick",
                "integer",
                false,
                "摆放起点 (tick); 默认 0 (只在给了 trackId 时有效)",
            ).with_default(ParamDefault::Int(0)),
            param(
                "durationTicks",
                "integer",
                false,
                "摆放时值 (tick, >= 1, 剪辑边界); 缺省由素材全长换算 ceil(frames * PPQ * bpm / (sampleRate * 60)) (只在给了 trackId 时有效)",
            ),
            param(
                "placementId",
                "string",
                false,
                "摆放的显式 EntityId; 缺省由 (片段, 音轨, 起点) 确定性派生 (只在给了 trackId 时有效)",
            ),
            param(
                "muted",
                "boolean",
                false,
                "摆放是否静音; 默认 false (只在给了 trackId 时有效)",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::EntityNotFound,
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
            ErrorCode::RenderFailed,
            ErrorCode::Conflict,
            ErrorCode::TrackNotFound,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-DIAGNOSTICS",
        name: "yeban_export_diagnostics",
        category: ToolCategory::Edit,
        summary: "导出诊断包（包内恒含 missing-audio-assets.json 缺失资产披露与可用日志，响应带 missingAudioAssets/missingAudioAssetCount）；setProjectConfig 工程配置：exportEnd 三档 lastNote/marker/fixedDuration（marker 用 endMarkerName 匹配播放标记/段落名，fixedDuration 用 endDurationSeconds）",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "outDir",
                "string",
                false,
                "输出目录; 缺省为系统临时目录 (响应里给出完整路径)",
                None,
                Some(1024),
            ),
            param(
                "includeProject",
                "boolean",
                false,
                "显式 opt-in: 是否把工程文档放进 project/ (默认 false, 隐私决定); 显式 true 但当前没有活跃工程 ⇒ 响亮拒绝且不写包",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite an existing same-named diagnostic bundle (default false: refuse with CONFLICT/exportTargetExists; true replaces it and the receipt discloses `overwritten`)",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "preflight",
                "boolean",
                false,
                "REQ-09：非渲染工程预检模式（默认 false）。为 true 时不写 zip 包，直接返回分级结构 `{ok, errors, warnings, info, missingAudioAssets, missingAudioAssetCount}`（检查路由/schema、采样与外置 IR 可达性、参数越界、侧链缺失 key；缺失音频资产逐条给 hash/originalPath/关联 clips）",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "analyzeAudioPath",
                "string",
                false,
                "REQ-10：分析单个音频文件（WAV/FLAC/OGG/AIFF），返回 durationSec/lufs/rmsDb/activeRmsDb/samplePeakDb/truePeakDb/crestDb 与 6 段频谱占比",
                None,
                Some(1024),
            ),
            bounded_param(
                "compareMasterPath",
                "string",
                false,
                "REQ-10：母带 A/B 对照目标音频路径（需与 `referenceAudioPath` 同给），输出 6 段频段差、LUFS/峰值差及可选保守 PEQ 建议",
                None,
                Some(1024),
            ),
            bounded_param(
                "referenceAudioPath",
                "string",
                false,
                "REQ-10：母带 A/B 对照参考音频路径（与 `compareMasterPath` 同给）",
                None,
                Some(1024),
            ),
            param(
                "suggestPeq",
                "boolean",
                false,
                "REQ-10：母带 A/B 对照时是否生成保守 PEQ 建议及模拟预测误差（默认 true）",
            ).with_default(ParamDefault::Bool(true)),
            bounded_param(
                "matchReferenceDir",
                "string",
                false,
                "REQ-10：参考分轨目录路径，按轨名匹配参考 WAV 并返回逐轨参考 RMS/activeRmsDb/LUFS 对照表",
                None,
                Some(1024),
            ),
            param(
                "dryRun",
                "boolean",
                false,
                "REQ-10 / REQ-12：`matchReferenceDir` / `wetDryTargets` 模式下是否仅返回对照表而不修改工程（默认 true；false 时写入内存工程并标脏）",
            ).with_default(ParamDefault::Bool(true)),
            param(
                "referenceTrackMap",
                "object",
                false,
                "REQ-10：显式分轨映射对象 `{ 工程轨名或 trackId: 参考文件名或路径 }`（如 `{\"人声·主唱\": \"p_vox.wav\"}`）；命中该轨时只认指定目标，目标缺失报 unmatched 并披露原因，不回退扫描替换",
            ),
            bounded_param(
                "referenceNamePattern",
                "string",
                false,
                "REQ-10：参考分轨命名模板（如 `p_{key}.wav`，支持 `{key}`/`{name}`/`{trackId}` 占位符）；未命中报 unmatched 并披露原因，不回退扫描替换。无显式指定时扫描精确同名优先，模糊子串命中带 matchMethod=fuzzySubstring 与 warnings，且 dryRun=false 不写入模糊校准",
                None,
                Some(256),
            ),
            param(
                "trackFilter",
                "array",
                false,
                "REQ-10：可选仅参与参考匹配的轨道名称或 trackId 白名单数组",
            ),
            bounded_param(
                "alignMasterToReference",
                "string",
                false,
                "REQ-10：可选整曲参考 WAV 路径；在分轨对照后按该参考 LUFS 调用 REQ-08 多轮母带对齐并返回 trace",
                None,
                Some(1024),
            ),
            param(
                "wetDryTargets",
                "object",
                false,
                "REQ-12：卷积混响目标实测湿/干能量比（dB）映射 `{ deviceId 或 轨名+设备名: targetDb }`；结合 `dryRun` 测算或写回 `conv_wet_trim_db`（钳制 -24..+24）并重渲验证",
            ),
            param(
                "setProjectConfig",
                "object",
                false,
                "exportEnd marker endMarkerName 工程级配置（REQ-03 / REQ-04 / REQ-11）：写入 `{ exportEnd?, sfzDefaultAmpVeltrack?, masterInputTrimDb?, masterAutoHeadroomPeakDb? }`（传 null 清除对应项）。`exportEnd` 支持三档 `endMode`: `lastNote` / `marker` / `fixedDuration`，配套字段 `endMarkerName`（marker 档：匹配播放标记 label/id 或曲式段落名/id，段落取末端 endTick；设置时校验名称存在，查 marker 可用 yeban_query_project 的 `fields:[\"markers\"]`）、`endDurationSeconds`（fixedDuration 必填；与 render 的 `durationSeconds` 同口径，按工程采样率换算须至少 1 帧且不超过单次上限 172800000 帧，不足 1 帧或超限在写入时响亮拒绝且 `stateChanged:false`，不持久化后静默取整）、`endPaddingSeconds`（尾部填充秒数，三档同义：fixedDuration 有效时长 = endDurationSeconds + endPaddingSeconds，lastNote/marker 在终点后叠加；写入时按工程采样率校验单字段不超过单次上限 172800000 帧，fixedDuration 两项合计超限同样在写入时以 INVALID_PARAMETER_RANGE/stateChanged:false 拒绝且不持久化；lastNote/marker 在内容末端叠加后超限仍在导出时响亮拒绝并点名 projectConfig.exportEnd 来源；有效时长经回执/manifest 的 frames 与 durationSeconds 披露）；与 endMode 不相关的字段（fixedDuration/lastNote 带 endMarkerName、lastNote/marker 带 endDurationSeconds）写入时响亮拒绝且 stateChanged:false，不会静默忽略。`masterAutoHeadroomPeakDb` 合法域与 render 参数 `autoHeadroomPeakDb` 一致为 -24..=12 dBFS。非法值返回结构化 InvalidParameterRange 错误且不改工程",
            ),
        ],
        errors: &[ErrorCode::IoError, ErrorCode::InvalidParameterRange, ErrorCode::Conflict],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-MIDI",
        name: "yeban_export_midi",
        category: ToolCategory::Edit,
        summary: "把活跃工程经 yeban-midi 的共享 SMF 映射导出成字节。不给 `path` 时以 base64 内联回传（readOnly，不落盘，调用方自行解码写盘）；给 `path` 时复用同一份 SMF 字节原子落盘并回执 `path`/`bytes`/`sha256`。`note.syllable`（非空）写成 `FF 05` 歌词元事件，条数是响应里的 `data.lyrics`；`phonemes` 没有 SMF 载体 ⇒ 只在工程真带 phonemes 时进 `data.unsupported`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "path",
                "string",
                false,
                "可选落盘目标 (.mid); 不给则维持 base64 内联回传不落盘; 给定则复用共享 SMF 字节原子写盘 (护栏同 render/stems: 拒绝覆盖工程/锁文件, 失败不留半文件)",
                None,
                Some(1024),
            ),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "startTick",
                "integer",
                false,
                "可选区间起点 tick（960 PPQ，左闭右开）：只导出 [startTick, endTick) 内容并平移到 tick 0；与 sectionId/sectionName 混给响亮拒绝",
            ).with_default(ParamDefault::Int(0)),
            param(
                "endTick",
                "integer",
                false,
                "可选区间终点 tick（右开，须大于 startTick）；缺省到内容末端",
            ),
            param(
                "sectionId",
                "string",
                false,
                "可选：按 section 身份（ULID）导出该段落区间，回执 range 回显 sectionId/sectionName；与 startTick/endTick 混给响亮拒绝",
            ),
            param(
                "sectionName",
                "string",
                false,
                "可选：按 section 名精确导出该段落区间（同名多个响亮拒绝并给候选，改用 sectionId）；回执 range 回显 section 身份",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::ClipNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-MUSICXML",
        name: "yeban_export_musicxml",
        category: ToolCategory::Edit,
        summary: "把活跃工程经 yeban-midi 的共享映射导出成 MusicXML 文本（缺省 `format:\"musicxml\"`），或经 `format:\"cueSheetText\"|\"cueSheetCsv\"` 导出舞台 cue 表（sections + placements：cue 号/名/备注/standby、clip 名、start、fade、trackGainDb（音轨电平 track.volume_db，非 cue/clip 增益；旧列名 gainDb 已改名，见回执 gainSource/gainColumnRenamedFrom）；`.txt`/`.csv` 后缀）。不给 `path` 时以 UTF-8 文本内联回传（readOnly，不落盘，调用方自行写盘）；给 `path` 时复用**同一份**文本原子落盘并回执 `path`/`bytes`/`sha256`，同时 `content` 仍内联回传（落盘不省正文：`inline:false` + `landed:true`，正文出现两份，选 `path` 只是多写一份盘上副本）；MusicXML 的 `.musicxml` 后缀**大小写不敏感**（`.MUSICXML` 同样接受，`.mxl`/`.xml`/无后缀响亮拒绝并点名实际后缀），cue sheet 只接受对应 `.txt`/`.csv`。`data.unsupported`（去重键名列表）与 `data.unsupportedCounts`（键 ⇒ 次数）只会出现登记过的 34 键，分两段：映射层跳过 26 键 —— `tempo-map-at-zero-ignored`（速度图 tick 0 项让位给工程 bpm）、`time-signature-map-at-zero-ignored`（拍号图 tick 0 项让位给工程拍号）、`track-missing`（display id 指向不存在的轨）、`master-track-clips-not-exported`（主总线轨带片段）、`audio-track-not-exported`（整条音频轨）、`inaudible-track-skipped`（静音或被独奏排除的 MIDI 轨）、`muted-placement-skipped`（静音或被独奏排除的摆放）、`missing-clip-pool-entry`（摆放指向不存在的 clip）、`loop-not-unrolled`（循环摆放不展开）、`audio-clip-not-exported`（轨内音频片段）、`note-probability-not-exported`、`note-ratchet-not-exported`、`note-micro-timing-not-exported`、`note-slide-not-exported`、`note-pitch-bend-not-exported`、`note-lyrics-not-exported`（六项表现力字段只计数不写谱）、`automation-lanes-not-exported`（启用的自动化泳道）、`track-delay-not-exported`（非零轨道延迟）、`routing-edges-not-exported`（路由边含发送不写谱）、`aux-track-not-exported`（辅助返回轨整轨跳过）、`insert-devices-not-exported`（设备插入链不写谱）、`section-markers-not-exported`（曲式段落标记不写谱）、`scene-markers-not-exported`（场景标记不写谱）、`placement-offset-not-exported`（摆放 offsetSamples 非零）、`placement-cues-not-exported`（摆放舞台 cue 不写谱；同时用 `cuesOmitted` 报丢失条数）、`empty-track-omitted`（无音符而被省略的轨道）；写出层降级 8 键 —— `zero-duration-note`（零时值剔除）、`pitch-out-of-range`（越界音高剔除）、`voice-or-staff-normalized`（声部/谱表归一为 1）、`overlapping-note`（同键重叠）、`duplicate-part-id`（部件 id 撞名）、`time-signature-at-zero-ignored`、`time-signature-record-invalid`（拍号事件落点/记录非法）、`zero-velocity-clamped`（velocity=0 的力度会被钳位为 1）。完整键表是 `domain/export_musicxml.rs` 的 `UNSUPPORTED_KEYS`（判据同源核对，新增计数键未登记即红）。`side_effect` 登记为 `disk` 是**条件性**的：只有给 `path` 时才真的写盘，不给 `path` 全程只读、零副作用。响应字段见 `domain/export_musicxml.rs` 的 `data()`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            enum_param(
                "format",
                false,
                "导出格式: 缺省 \"musicxml\"; \"cueSheetText\" / \"cueSheetCsv\" 导出舞台 cue 表文本 (含 sections 与 placements 的 cue 号/名/备注/standby、clip 名、startTick、fade、trackGainDb（音轨电平）)。未知值 ⇒ INVALID_PARAMETER_RANGE (unsupportedExportFormat)",
                export_musicxml_formats,
            ),
            bounded_param(
                "path",
                "string",
                false,
                "可选落盘目标（MusicXML 只接受 .musicxml 后缀；cueSheetText 只接受 .txt，cueSheetCsv 只接受 .csv；大小写不敏感；不匹配响亮拒绝并点名实际后缀；目标已存在默认拒绝覆盖）；不给则维持 UTF-8 文本内联回传不落盘；给定则复用共享文本原子写盘（护栏同 render/stems：拒绝覆盖工程/锁文件，失败不留半文件），且 `content` 仍内联回传",
                None,
                Some(1024),
            ),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "startTick",
                "integer",
                false,
                "可选区间起点 tick（960 PPQ，左闭右开）：只导出 [startTick, endTick) 内容并平移到 tick 0；与 sectionId/sectionName 混给响亮拒绝",
            ).with_default(ParamDefault::Int(0)),
            param(
                "endTick",
                "integer",
                false,
                "可选区间终点 tick（右开，须大于 startTick）；缺省到内容末端",
            ),
            param(
                "sectionId",
                "string",
                false,
                "可选：按 section 身份（ULID）导出该段落区间，回执 range 回显 sectionId/sectionName；与 startTick/endTick 混给响亮拒绝",
            ),
            param(
                "sectionName",
                "string",
                false,
                "可选：按 section 名精确导出该段落区间（同名多个响亮拒绝并给候选，改用 sectionId）；回执 range 回显 section 身份",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-IMPORT-MIDI",
        name: "yeban_import_midi",
        category: ToolCategory::Edit,
        summary: "从磁盘导入 Standard MIDI File (.mid) 到指定空 MIDI 片段，采纳头元数据并原子提交撤销历史。多轨拆分 (`splitTracks:true`) 自动新建轨并连 master (单位增益)；未采纳元数据原因见 `data.losses.aux_events`，响应字段见 `domain/import_midi.rs` 的 `describe()`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "源标准 MIDI 文件 (.mid) 磁盘路径",
                None,
                Some(1024),
            ),
            param(
                "trackId",
                "string",
                false,
                "可选的目标音轨 EntityId (26 字符 ULID)；缺省由 destination 选择第一条**带 MIDI 片段**的非 master 音轨（与 app CLI 的 --import-midi 同一条规则；音频片段不会成为目标）",
            ),
            param(
                "clipId",
                "string",
                false,
                "可选的目标片段 EntityId (26 字符 ULID)；缺省取目标音轨上的第一个 **MIDI** 摆放（音频摆放跳过）；显式指定 `clipId` 时：音频片段 ⇒ 拒绝，非空 MIDI ⇒ CONFLICT；缺省时若默认目标非空则自动新建空片段（T-FIX-364），不报 CONFLICT",
            ),
            param(
                "splitTracks",
                "boolean",
                false,
                "可选的目标行为：是否将多轨 SMF 中的后续音符轨道拆分到新轨道，缺省为 true",
            ).with_default(ParamDefault::Bool(true)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
            ErrorCode::TrackNotFound,
            ErrorCode::ClipNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-IMPORT-MUSICXML",
        name: "yeban_import_musicxml",
        category: ToolCategory::Edit,
        summary: "从磁盘导入 MusicXML / .mxl 文件到指定空 MIDI 片段，采纳速度/拍号并原子提交撤销历史。调号不采纳（key/clef 未实现，见 unsupportedElements），响应无 adoptedKeySignature 字段。部件不分轨（全部音符合成单轨）；未采纳元数据原因见 `data.losses.aux_events`，响应字段见 `domain/import_musicxml.rs` 的 `describe()`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "源 MusicXML (.musicxml) 或压缩 (.mxl) 文件磁盘路径",
                None,
                Some(1024),
            ),
            param(
                "trackId",
                "string",
                false,
                "可选的目标音轨 EntityId (26 字符 ULID)；缺省由 destination 选择第一条**带 MIDI 片段**的非 master 音轨（与 app CLI 的 --import-musicxml 同一条规则；音频片段不会成为目标）",
            ),
            param(
                "clipId",
                "string",
                false,
                "可选的目标片段 EntityId (26 字符 ULID)；缺省取目标音轨上的第一个 **MIDI** 摆放（音频摆放跳过）；显式指定 `clipId` 时：音频片段 ⇒ 拒绝，非空 MIDI ⇒ CONFLICT；缺省时若默认目标非空则自动新建空片段（T-FIX-364），不报 CONFLICT",
            ),
            param(
                "splitTracks",
                "boolean",
                false,
                "Whether to split multi-part MusicXML scores into separate MIDI tracks (default true).",
            ).with_default(ParamDefault::Bool(true)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
            ErrorCode::TrackNotFound,
            ErrorCode::ClipNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SFZ-LOAD",
        name: "yeban_load_sfz",
        category: ToolCategory::Edit,
        summary: "装载 SFZ v2 乐器并返回区域数与会话内 instrumentId。`data.silentRegionCount` 为静音区域数（缺样本 + 内建静音）。样本读不到时 status 仍是 success，但 `warnings[]` 点名 `sfzSamplesUnreadable`（采样器轨没有正弦回退；全部样本读不到时绑轨整轨静音，部分缺层时仅命中缺层样本的区域静音、其余区域照常发声）。解析器非致命降级逐条进 `warnings[]`；CC 门控普查非 0 时点名 `sfzCcGatedSilence`；样本被预算跳过时 `data.sampleTruncation` 记账。含 keyswitch 门控时 `data.keyswitch` 回读映射（range/mapping/downKeys/upKeys/defaultKey）与开机当前层 `currentLayer`，逐区 `regionDetails[].keyswitch` 点名 swLast/swDefault/swRange/swDown/swUp/swPrevious/label（无门控为 null）。23 个 `fil_type` 全部可装载且全部有 DSP 实现（`unsupportedFilterTypes[]` 恒为空）。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::SessionState,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "磁盘上的 .sfz 文件路径 (空串/目录/不存在 ⇒ `IO_ERROR` 或 `INVALID_PARAMETER_RANGE`; 联集里没有专门的 SFZ 错误码, 且不许发明)。同一份内容已登记 ⇒ 复用登记项, 响应回报**登记时**的路径 (本次路径只用于读文件算内容摘要, 不改变登记项)",
                None,
                Some(1024),
            ),
            param(
                "sampleHz",
                "number",
                false,
                "样本侧采样率 (Hz); 只进报告 (响应里的 `sampleHz` 回显, dryRun 预览同样回显), 本仓不读采样文件、也不计算播放速率比; 缺省 48000。同一份内容已登记 ⇒ 复用登记项, 本次的取值不生效 (回报登记时的值)",
            ).with_default(ParamDefault::Float(48000.0)),
            param(
                "maxSampleFiles",
                "integer",
                false,
                "本次装载最多读多少个**不同**样本文件 (去重后); 缺省 1024, `0` = 不限。真实大库一件乐器就有上百份不同样本, 缺省太小会把音区/力度层砍掉 —— 采样器轨没有正弦回退, 砍掉的音区就是数字静音。截断响亮报告 (`sampleTruncation` 记账 + `sfzSampleBudgetTruncated` 警告 + 逐条 `sampleFailures`), 预算在响应 `sampleLimits` 回显",
            ).with_default(ParamDefault::Int(1024)),
            param(
                "maxSampleFrames",
                "integer",
                false,
                "本次装载最多读入多少帧 (所有文件合计, 按**解码后**规模算); 缺省 134217728, `0` = 不限。旧缺省 8000000 帧只够 181 s 单声道, 而 VSCO-2-CE 的 FHornSus 一件就要 1266 万帧 ⇒ 读数 `regions=29 samples=17 silent=12`。缺省于 2026-11-18 升到 2^27 (= 256 MiB 单文件门以 16-bit 单声道计的帧数), 任何过单文件门的文件必过本门, 本门只约束同轨多文件合计",
            ).with_default(ParamDefault::Int(134217728)),
            param(
                "initialCc",
                "object",
                false,
                "用户初始 CC (控制器号 → 值, 如 `{\"1\": 64}`): 与文件 `<control> set_ccN` 并入同一张 CC 种子表 (用户值覆盖文件值), 装载时播种。控制器号与值合法域均为 0..=127, 越界响亮拒绝、⛔ 不钳位。给了它时 `data.ccGateCensus` 按生效种子算, 响应回显 `data.initialCc`",
            ).with_default(ParamDefault::EmptyObject),
            param(
                "lazy",
                "boolean",
                false,
                "When true, parse SFZ and validate metadata/CC census without eagerly decoding sample PCM frames (default false).",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[ErrorCode::IoError, ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SFZ-WAV",
        name: "yeban_render_sfz_wav",
        category: ToolCategory::Edit,
        summary: "用已装载的 SFZ 乐器把活跃工程的 MIDI 音符离线渲染成 24-bit WAV 并原子落盘",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            param(
                "instrumentId",
                "integer",
                true,
                "`yeban_load_sfz` 返回的会话内 instrumentId; 未知取值 ⇒ `INVALID_PARAMETER_RANGE` (`sfzInstrumentNotFound`)",
            ),
            param(
                "velocity",
                "integer",
                false,
                "整段统一的力度覆盖 (0..=127): 给了 ⇒ 每个音符改用这个力度（区域选择 matches_velocity 与增益都随之改变）; 不给 ⇒ 用工程里每个音符自己的力度",
            ),
            param(
                "frames",
                "integer",
                true,
                "输出总帧数 (> 0; 上限 172800000 帧 = 1 小时 @48 kHz); 它就是输出时长, 不是估算",
            ),
            param(
                "sampleRate",
                "integer",
                false,
                "输出采样率 (Hz): 8000..=192000 的整数; 缺省 48000；越界/非整数 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"sampleRateOutOfRange\"`)",
            ).with_default(ParamDefault::Int(48000)),
            param(
                "toneHz",
                "number",
                false,
                "内存正弦样本的频率 (Hz); 缺省 440。样本数据来自它（仅当区域没有可用采样文件时才走这条内存正弦回退；调用方给了 samples 时按 SFZ 的 sample= 读文件）",
            ).with_default(ParamDefault::Float(440.0)),
            bounded_param(
                "path",
                "string",
                true,
                "输出 WAV 路径 (空串/撞工程文件/撞 .yeban.lock ⇒ `INVALID_PARAMETER_RANGE`)",
                None,
                Some(1024),
            ),
            param(
                "note",
                "integer",
                false,
                "只在**活跃工程已排程的 MIDI 音符**里筛出这一个音高 (0..=127); 不给 = 不过滤。⛔ 它不是单音试听器: 工程里没有该音高的音符 ⇒ 仍写出合法 WAV 但全部为零帧, 回执会带 `notesEmpty.reason`。若窗口内的音符全部无声（只落在 `sample=*silence` 区域上、或全无区域命中），回执另带 `silentRender`（`reason` 为 `allNotesBuiltinSilence` / `allNotesSilent`）；有任何音符发声时不带该键",
            ),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::RenderFailed,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-RECORD-WAV",
        name: "yeban_record_wav",
        category: ToolCategory::Edit,
        summary: "按 ARCH-REC-001 的三段 (预分配无锁环 + 整帧原子推送 + 后台抽干) 录一段内存测试音成 24-bit WAV",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "输出 WAV 路径 (空串/撞工程文件/撞 .yeban.lock ⇒ `INVALID_PARAMETER_RANGE`; 长度界与其他工具的 path 一致 = 无界)",
                None,
                Some(1024),
            ),
            param(
                "seconds",
                "number",
                false,
                "录制秒数 (> 0; 上限 3600 秒, 且 seconds × sampleRate ≤ 11520000 帧); 缺省 2.0。实际写出帧数由环与抽干决定, 响应分列 `requestedFrames` / `framesWritten` / `dropped`",
            ).with_default(ParamDefault::Float(2.0)),
            schema_param(
                "sampleRate",
                "integer",
                false,
                "采样率 (Hz): 只接受工程支持的 44100 / 48000 / 88200 / 96000 / 192000; 缺省 48000。其它值 ⇒ `INVALID_PARAMETER_RANGE`",
                sample_rate_enum_schema,
            ).with_default(ParamDefault::Int(48000)),
            param(
                "channels",
                "integer",
                false,
                "声道数: 只接受 1 (单声道) 或 2 (立体声); 缺省 2",
            ).with_default(ParamDefault::Int(2)),
            param(
                "capacityFrames",
                "integer",
                false,
                "无锁环容量 (帧, > 0, ≤ 1920000 = 192 kHz 下 10 秒); 缺省 = 采样率 × 1000ms / 1000 (即 1 秒的环)。故意给小的值可观测到 `dropped`",
            ),
            param(
                "drainBatch",
                "integer",
                false,
                "抽取批大小 (帧/次 `pump`, > 0, ≤ 1920000); 缺省 4096。生产与消费按它**交错**",
            ).with_default(ParamDefault::Int(4096)),
            param(
                "toneHz",
                "number",
                false,
                "内存测试音的频率 (Hz, > 0); 缺省 440。⛔ 不是声卡输入",
            ).with_default(ParamDefault::Float(440.0)),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::IoError,
            ErrorCode::RenderFailed,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-MIDI-INPUT",
        name: "yeban_midi_input_probe",
        category: ToolCategory::Query,
        summary: "打开一个物理 MIDI 输入端口并收一段事件窗口（只读；yeban-app 默认档已含 `midi-input`；独立 `yeban-mcp` 默认档**不含**该 feature，未启用时如实报结构化不可用（errorKind: buildFeatureRequired），需 `--features midi-input` 重新构建）。端口只在事件窗口内持有，返回前关闭；不注册进会话 registry、不改工程、不落盘。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            bounded_param(
                "port",
                "string",
                false,
                "端口选择: 全十进制字符串 (如 \"0\") 按端口下标; 否则按**大小写不敏感的名字子串**匹配。缺省仅在**恰好一个**端口时合法 (两个同型号设备时\"默认挑第一个\"会让调用方以为在跟另一台说话) ⇒ 否则 `INVALID_PARAMETER_RANGE` (reason: midiInputPortRequired / midiInputNoSuchPortIndex / midiInputUnknownPort / midiInputAmbiguousPort); 空串按歧义拒绝",
                None,
                Some(200),
            ),
            param(
                "seconds",
                "number",
                false,
                "收取窗口秒数 (0 < seconds <= 60); 缺省 3。本工具在请求线程上**真的等**这段窗口",
            ).with_default(ParamDefault::Float(3.0)),
        ],
        errors: &[ErrorCode::Conflict, ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-LIST-PROPOSALS",
        name: "yeban_list_proposals",
        category: ToolCategory::Query,
        summary: "列出当前**未合并**的提案（只读）：每条给 `proposalId` / `branch` / `kind` / `title` / `status` / `opCount` / `opKinds` 等。计数口径：`openCount` 恒为**全部**未合并提案数（不随 `kind` 过滤变化）、`filteredCount` 为本次返回条数、`kindFilter` 回显过滤条件（无过滤为 `null`）、`totalCount` 为全部提案记录数（含已合并/已拒绝）——带 `kind` 时看 `filteredCount` 判断本类条数、看 `openCount` 判断是否还有其他类别待处理。没有未合并的提案 ⇒ `proposals: []` + 一句 `note`（⛔ 不报错）。没有活跃工程（未打开 / 已关闭）⇒ 同样空清单 + `activeProject:false` + note 明示无活跃工程，⛔ 不返回已关闭工程的陈旧提案、不引导 merge/reject；重开工程后其已保存提案恢复。未合并提案随工程容器落盘：保存后重开工程（或进程重启后重新打开）会恢复它们，`proposalId` 不变、可继续 merge / reject。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[enum_param(
            "kind",
            false,
            "只看某一类提案 (过滤只影响 `proposals`/`filteredCount`; `openCount` 恒为全部未合并数、`totalCount` 恒为全部提案记录数, 回执 `kindFilter` 回显本过滤); 合法值见本参数的 enum 数组 (来源 `domain::proposal::PROPOSAL_KINDS`, 与提案恢复白名单 / 清单筛选 / 生产者常量同一张表: section / notes / macro / plugin / preset / move_track / generate_drum_pattern / otcp-correct / freeze / beat_import); 其余取值 ⇒ `INVALID_PARAMETER_RANGE` (⛔ 不静默返回全部)",
            proposal_kind_enum,
        )],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-AUDITION-PROPOSAL",
        name: "yeban_audition_proposal",
        category: ToolCategory::Query,
        summary: "对指定**未合并**提案做 dryRun 试听：在提案分支的克隆体上（proposal_project_after）跑与 yeban_render_master 同一条渲染路径，回传 base64 WAV、sha256、时长、实测 truePeakDbtp 与 loudness。**不改提交图谱、不改提案记录、不落盘**；听到的就是将来 merge 会得到的同一分支。只渲染前 `seconds` 秒（缺省 10，1..=30），避免长工程把回包撑爆。`identicalToMain` 按同窗渲染字节/sha 与主线比较（freeze/改色/静音轨编辑等无听感差异 ⇒ true，并给 `mainlineSha256` 与 `noDifferenceReason`）；`idempotencyKey` 无论是否给 `outputPath` 都生效（同键同参回 `replayed:true` 缓存、同键异参 `idempotencyKeyConflict` 零执行、提案 merged/rejected 后同键重放仍回缓存）。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "proposalId",
                "string",
                true,
                "未合并提案的 26 字符 ULID（与 yeban_list_proposals 的 proposals[].proposalId 同形）；不存在/已合并/已拒绝 ⇒ PROPOSAL_NOT_FOUND 或 CONFLICT",
            ),
            param(
                "seconds",
                "number",
                false,
                "试听片段秒数（0 < seconds <= 30）；缺省 10。走渲染器的 durationSeconds，从 0 tick 起算",
            ).with_default(ParamDefault::Float(10.0)),
            bounded_param(
                "outputPath",
                "string",
                false,
                "Optional WAV output path; when given, writes the audition WAV to disk and omits wavBase64 (receipt < 10 KB).",
                None,
                Some(1024),
            ),
            param(
                "overwrite",
                "boolean",
                false,
                "When outputPath is given, whether to overwrite an existing file (default false).",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::ProposalNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
            ErrorCode::DiskFull,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SCENE-LAUNCH",
        name: "yeban_launch_scene",
        category: ToolCategory::LongTask,
        summary: "把一次**量化场景启动**交给宿主: `sceneId` 必须是当前工程里的场景; 成功响应的 `data.queued` 只代表**已交给宿主** (宿主在量化点调用引擎), ⛔ 不代表已生效; `data.applied` 恒为 `false`。`data` 共 11 个键：`queued`、`applied`、`sceneId`、`sceneIndex`、`sceneName`、`tempoBpm`、`tempoSource`、`quantization`、`timeSignature`、`host`、`note`；其中 `quantization` 回读工程 `transport.launch_quantization`，本工具**没有** `quantization` 入参。生效读数用 `yeban_query_engine_state` 的 `engine.sceneLaunchesApplied`。形态 B（独立 stdio 进程）不托管引擎 ⇒ 响亮报 `CONFLICT` (`reason:\"engineUnavailable\"`), ⛔ 不静默成功",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[param(
            "sceneId",
            "string",
            true,
            "场景身份（26 字符 ULID；与 yeban_query_project 的 entities[] 里 kind == \"scene\" 的 id 同形）。合法但不在当前工程里 ⇒ ENTITY_NOT_FOUND (reason sceneNotFound, 带 sceneCount)；⛔ 不回落第一个场景",
        )],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::EntityNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::OutOfRange,
            ErrorCode::Conflict,
            ErrorCode::Busy,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-STEMS",
        name: "yeban_export_stems",
        category: ToolCategory::Edit,
        summary: "将活跃工程每条能出信号的轨（源节点轨 + 有内容的总线/分组/Aux 轨）分别弹成 32-bit float WAV 分轨（N+1 次渲染，无抖动不重定响度，保轨间电平），并在 `outDir` 写 `stems-manifest.json`。mute/solo 不参与选取；目标文件已存在 ⇒ 整批拒绝 (`CONFLICT`)；主总线及无通路/无内容轨记入 `skippedTracks[]`；AuxReturn 总线缺省不导（`includeBuses:true` 才导）；`trackIds` 传空数组 ⇒ `INVALID_PARAMETER_RANGE`（省略为全部）；`dryRun` 只测不写。响度口径：每轨 `integratedLufs` 保留 ITU-R BS.1770-4 标准门限积分（400 ms 块/100 ms 跳，绝对门限 -70 LUFS + 相对门限 -10 LU；整段渲染窗口扫描，零能量静音填充块不参与平均）；短音效在绝对门限跨阈时该标准值会跳变，另提供 `scaleInvariantIntegratedLufs`（非标准线性参考：无绝对门限，块入围线为距最响块不超过 60 LU，再过 -10 LU 相对门限，随增益严格平移），对齐目标 LUFS 时用 `targetLufs - scaleInvariantIntegratedLufs` 一遍算增益；`loudnessMeasurement` 在响应、manifest 与 dryRun 预览中披露两套门限/块长/静音填充口径。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "outDir",
                "string",
                true,
                "分轨落盘的目录。不存在时在**写盘时**创建 (`validate` 只读不建, `dryRun` 不创建); 已存在但不是目录 ⇒ `INVALID_PARAMETER_RANGE` 带 `notADirectory`",
                None,
                Some(1024),
            ),
            param(
                "trackIds",
                "array",
                false,
                "可选: 只导这些轨 (26 字符 ULID 数组, 顺序无关, 重复会被去重)。缺省 = 工程里每一条能出信号的轨（源节点轨 + 有内容且能到主总线的总线/分组/Aux 轨；主总线/空轨/无通路轨不在缺省集合）。点名**不改变**帧数基线 (公共帧数仍来自整工程基线渲染) ⇒ 子集与全集的每条 stem 逐字节相同; 未知身份 ⇒ `TRACK_NOT_FOUND` 带 `unknownTrackIds`",
            ),
            param(
                "includeBuses",
                "boolean",
                false,
                "可选: `true` 时把 AuxReturn 总线也当成一等分轨导出（逐轨隔离渲染、取其在主总线上的实际贡献）；缺省 `false`：AuxReturn 总线不占序号、不出文件，在 `data.skippedTracks[]` 以 `auxReturnBus` 点名",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "includeMuted",
                "boolean",
                false,
                "Whether to export muted tracks (default false: skip with SkipReason::MutedTrack in skippedTracks[]).",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "sampleRate",
                "integer",
                false,
                "可选输出采样率 (Hz): 44100 / 48000 / 88200 / 96000 / 192000；缺省 = 工程采样率。分轨与清单的 stemsBasis.sampleRate 同此口径",
            ),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite existing stem files and manifest (default false: refuse with CONFLICT)",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "startTick",
                "integer",
                false,
                "可选：分轨区间起点 tick（960 PPQ，左闭右开，与 `yeban_render_master` 的 `startTick` 同一语义与校验）。缺省 = 0；与 `endTick` 同时给时必须 startTick < endTick，否则 `INVALID_PARAMETER_RANGE`。换算为空/起点越过内容末端 ⇒ `RENDER_FAILED`；终点越过内容末端钳位到内容末端并给出 `renderRangeClampedToContentEnd` warning（不静默，响应与 manifest 的 `renderRange.endTick` 报实际生效值、请求值放 `requestedEndTick`，warning 同步披露两者）；但请求区间换算帧数超过单次上限 172800000 帧 ⇒ `RENDER_FAILED` 响亮拒绝、不落盘（detail 含 `requestedFrames`/`maxFrames`），不钳位放行；已解析区间写入 manifest 的 `renderRange` 与响应。",
            ).with_default(ParamDefault::Int(0)),
            param(
                "endTick",
                "integer",
                false,
                "可选：分轨区间终点 tick（960 PPQ，左闭右开，与 `yeban_render_master` 的 `endTick` 同一语义与校验）。缺省 = 全工程内容末端；越过内容末端钳位并给 warning；区间内每条分轨帧数一致（共用同一 `renderRange`）。",
            ),
            param(
                "sectionId",
                "string",
                false,
                "可选：按 section 身份（ULID）导出该段落区间（等价 startTick/endTick=section 区间），回执回显 sectionId/sectionName；与 startTick/endTick 混给响亮拒绝",
            ),
            param(
                "sectionName",
                "string",
                false,
                "可选：按 section 名精确导出该段落区间（同名多个响亮拒绝并给候选）；回执回显 section 身份",
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::TrackNotFound,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-LIST-INSTRUMENTS",
        name: "yeban_list_instruments",
        category: ToolCategory::Query,
        summary: "列出本会话已装载的 SFZ 乐器（会话运行态不落盘，空时返回空数组 + `note`）。装乐器用 `yeban_load_sfz`，绑轨用 `yeban_edit_notes` 的 `insertDevice`。传 `directory` 时改扫磁盘目录（不查会话、不装载；目录不存在 ⇒ `IO_ERROR`）；目录模式支持 `query` 过滤与 `limit`/`offset` 窗口，扫描结果按目录树指纹缓存、树未变不重解析（`refresh:true` 强制重扫）；目录模式默认排除隐藏条目并披露计数、跟随 symlink 目录（环/别名跳过披露）、断链与同文件别名/同内容副本披露，坏 SFZ 以 parseError/valid 标注、零 region 以 warnings:[noRegions] 标注。传 `includeEffectParams:true` 或 `effectGroup` 可同时返回内置效果器参数注册表。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            bounded_param(
                "directory",
                "string",
                false,
                "可选: 目录模式的根目录（磁盘路径）；给出时递归扫描该目录的 SFZ 与 manifest，不查会话 registry；不存在/不是目录 ⇒ `IO_ERROR`；不给 = 会话模式（既有行为）",
                None,
                Some(1024),
            ),
            param(
                "includeEffectParams",
                "boolean",
                false,
                "可选: true 时在同一次会话模式响应里返回引擎认的**全部效果器参数**（`data.effectParams[]`: 规范名 / canonicalName / aliases / unit / min / max / default / doc / group / consumed）与分组表 `data.effectGroups[]`（与 insertDevice 校验同一份词表）。consumed:true = 引擎真的消费；未列出的名字只存储不生效（由 insertDevice 的 warnings 点名）。与 directory 同给 ⇒ INVALID_PARAMETER_RANGE",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "effectGroup",
                "string",
                false,
                "可选: 只返回某个器件分组的参数（id 逐字取自 effect_params 模块的 EFFECT_GROUPS 常量，如 reverb / eq / channelStrip）；未知分组 ⇒ INVALID_PARAMETER_RANGE（unknownEffectGroup，带 availableGroups）。给出时隐含 includeEffectParams:true",
            ),
            param(
                "includeArticulations",
                "boolean",
                false,
                "可选 (缺省 false): 为 true 时在会话模式响应中附加正式奏法/技法模型 (`articulationSpec`: CC20 四分区与键位开关 12..=17) 与各内置引擎支持的 MIDI CC 矩阵 (`midiCcSupport`)",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "query",
                "string",
                false,
                "可选（仅目录模式）: 对 SFZ 路径做大小写不敏感子串过滤；只解析命中的乐器，响应带 matchedCount/totalCount。无 directory 时给出 ⇒ INVALID_PARAMETER_RANGE",
                None,
                Some(200),
            ),
            bounded_param(
                "limit",
                "integer",
                false,
                "可选（仅目录模式）: 窗口大小 1..=1000；不给 = 返回全部命中（兼容旧行为）。响应带 hasMore/nextOffset 供续取。无 directory 时给出 ⇒ INVALID_PARAMETER_RANGE",
                Some(1),
                Some(1000),
            ),
            bounded_param(
                "offset",
                "integer",
                false,
                "可选（仅目录模式）: 跳过的命中数（缺省 0，上限 100000）。无 directory 时给出 ⇒ INVALID_PARAMETER_RANGE",
                Some(0),
                Some(100_000),
            ).with_default(ParamDefault::Int(0)),
            param(
                "refresh",
                "boolean",
                false,
                "可选（仅目录模式）: true 时绕过目录扫描缓存强制重解析；缺省 false，目录树指纹未变时复用缓存条目（响应 cacheHit 点名）。无 directory 时给出 ⇒ INVALID_PARAMETER_RANGE",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::IoError],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SCAN-PLUGINS",
        name: "yeban_scan_plugins",
        category: ToolCategory::Query,
        summary: "⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不扫描、不加载；vst3GuiOnly 是终态拒绝，不是可修正的参数错误，改参数重试不会成功。原只读枚举语义：VST3 扫 `YEBAN_VST3_PATHS` 与平台 VST3 标准根、CLAP 扫 `YEBAN_CLAP_PATHS` 与平台 CLAP 标准根（各扫各根，`paths` 额外目录两边都算），逐个打开枚举实例化探针，失败记原因不中断；额外目录不存在或读不了逐条点名（missing_roots 与 unreadable_roots 分列），不静默跳过。GUI 插件禁用表（plugin_status，上限 512 条）参与扫描：模块级禁用条目整模块跳过不探针，类级禁用条目不产出该类行、改产合成禁用行；路径按分隔符与 Windows 大小写规范化比较。扫描只证明能打开实例化通过验证激活，不证明真实工程里出声。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[array_param(
            "paths",
            false,
            "额外扫描目录（数组，逐项为路径字符串），VST3 与 CLAP 两边都算；不给则只扫环境变量（`YEBAN_VST3_PATHS` 与 `YEBAN_CLAP_PATHS`）与平台标准根；不存在的目录逐条点名记 missing_roots、读不了的记 unreadable_roots，不静默跳过",
            crate::tools::string_items,
        )],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-LOAD-PLUGIN",
        name: "yeban_load_plugin",
        category: ToolCategory::Edit,
        summary: "⛔ 已按 Wang 2026-11-24 裁决硬禁用（VST3 只接 GUI、MCP 不接）：调用一律返回 vst3GuiOnly，不加载插件；vst3GuiOnly 是终态拒绝，不是可修正的参数错误，改参数重试不会成功。原装载语义：验证加载一个 VST3 插件并经提案路径挂到指定轨道（`kind` 缺省 `instrument`）；测试桩 `stub:sine`/`stub:gain` 可用（仅测试夹具）。",
        scope: Scope::AppNative,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                true,
                "目标音轨 EntityId（26 字符 ULID）；设备追加到该轨 devices 末尾；音轨不存在 ⇒ `TRACK_NOT_FOUND`",
            ),
            bounded_param(
                "pluginPath",
                "string",
                true,
                "插件路径：.vst3 包路径、散动态库路径，或测试桩 stub:sine（仅测试夹具）；打不开 ⇒ `IO_ERROR`",
                None,
                Some(1024),
            ),
            bounded_param(
                "pluginId",
                "string",
                false,
                "类名或类 CID 十六进制；不给则按 `kind` 取首个同类；指名类不存在或 kind 不对 ⇒ `INVALID_PARAMETER_RANGE`",
                None,
                Some(256),
            ),
            param(
                "kind",
                "string",
                false,
                "插件种类：`instrument`（缺省，挂 ExternalInstrument）或 `effect`（挂 ExternalEffect）；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ).with_default(ParamDefault::Str("instrument")),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案；true = 同一次调用内背靠背执行既有的合并实现（与 `yeban_edit_notes` 同一条纪律）",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]：`autoMerge` 合并提交的信息，只随 `autoMerge:true` 生效；缺省同手动合并的既有缺省",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ARA-BIND",
        name: "yeban_ara_bind",
        category: ToolCategory::Edit,
        summary: "把一段音频 wav 绑定到 ARA 插件（ARA2 宿主原型）：plan 只做实参校验 + wav 解码，apply 打开 ARA 会话并以 sessionId 登记进会话 registry。绑定不改工程、不落盘（会话运行态；打开/关闭工程整体重置）；sessionId 只在本会话有效。pluginId 不给则取首个 ARA 类；MIDI 轨不能挂 ARA（须先渲染成音频）。",
        scope: Scope::AppNative,
        side_effect: SideEffect::SessionState,
        params: &[
            bounded_param(
                "pluginPath",
                "string",
                true,
                "插件路径：.vst3 包路径或散动态库路径；须位于平台插件标准根或环境变量 `YEBAN_VST3_PATHS`/`YEBAN_CLAP_PATHS` 指定的目录内（根外 ⇒ `pluginPathNotAllowed`）；打不开 ⇒ `IO_ERROR`",
                None,
                Some(1024),
            ),
            bounded_param(
                "pluginId",
                "string",
                false,
                "ARA 类名；不给则取首个 ARA 类；指名类不存在或无同名 Audio Module 类 ⇒ `INVALID_PARAMETER_RANGE`",
                None,
                Some(256),
            ),
            bounded_param(
                "wavPath",
                "string",
                true,
                "片段 wav 路径；解码失败 ⇒ `IO_ERROR`",
                None,
                Some(1024),
            ),
            schema_param(
                "tempoBpm",
                "number",
                false,
                "片段速度（BPM）；缺省 120；须为有限正数（> 0）",
                positive_number_extra_schema,
            ).with_default(ParamDefault::Float(120.0)),
            schema_param(
                "loopIterations",
                "integer",
                false,
                "循环迭代数；缺省 1；须 ≥ 1 且 ≤ 4096（上限与宿主 MAX_LOOP_ITERATIONS 同源）",
                ara_loop_iterations_extra_schema,
            ).with_default(ParamDefault::Int(1)),
            param(
                "muted",
                "boolean",
                false,
                "静音摆放；缺省 false；静音时不建 playback region",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::IoError],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ARA-QUERY",
        name: "yeban_ara_query",
        category: ToolCategory::Query,
        summary: "ARA 会话的分析状态与内容查询（只读）：回 sessionId、factory 名与版本、analysisAvailable、regionCount、head/tail 秒数、notes（可用时）与 notesError（不可用时）。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`；内容不可用时不报错（状态查询工具报状态，不把未完成当失败）。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[bounded_param(
            "sessionId",
            "string",
            true,
            "会话 id（`yeban_ara_bind` 的响应）；不存在 ⇒ `INVALID_PARAMETER_RANGE`",
            None,
            Some(200),
        )],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ARA-RENDER",
        name: "yeban_ara_render",
        category: ToolCategory::Edit,
        summary: "把已绑定 ARA 会话离线渲染成 WAV（ARA2 宿主原型）：按块调处理器渲染整段，编成 32-bit float WAV 后原子落盘。回帧数、峰值、非零帧数、字节数与文档 blob 的字节数与 SHA-256。渲染仅支持 44100Hz 片段，非 44100 片段响亮失败、不静默变调或截断。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "sessionId",
                "string",
                true,
                "会话 id（`yeban_ara_bind` 的响应）；不存在 ⇒ `INVALID_PARAMETER_RANGE`",
                None,
                Some(200),
            ),
            bounded_param(
                "outPath",
                "string",
                true,
                "输出 wav 路径；父目录不存在 ⇒ `IO_ERROR`",
                None,
                Some(1024),
            ),
            param(
                "blockFrames",
                "integer",
                false,
                "渲染块大小；缺省 1024；须在 1..=4096 内",
            ).with_default(ParamDefault::Int(1024)),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::IoError],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-ARA-UNBIND",
        name: "yeban_ara_unbind",
        category: ToolCategory::Edit,
        summary: "解绑并释放一个已绑定的 ARA 会话: 从会话 registry 移除该 sessionId, 插件实例的资源随之释放。只动会话态, 不改工程、不落盘; 解绑后该 id 立即失效。会话数达上限时用本工具回收旧会话即可继续绑定。会话不存在 ⇒ `INVALID_PARAMETER_RANGE` + `araSessionNotFound`",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::SessionState,
        params: &[bounded_param(
            "sessionId",
            "string",
            true,
            "要解绑的会话 id（`yeban_ara_bind` 的响应）；不存在 ⇒ `INVALID_PARAMETER_RANGE`",
            None,
            Some(200),
        )],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SVS-SUBMIT",
        name: "synthesize_singing",
        category: ToolCategory::LongTask,
        summary: "把乐谱提交到伶人 SVS 服务（只提交、不含推理）：`parts` 每项 `{label, score, voice_id, model?, variant?, takes?, seeds?, options?}`；`score = {bpm, language?, notes: [{lyric, midi, start_s, dur_s, tie?, phoneme?}]}`，`lyric` 为 `''` 或 `'<SP>'` 表示休止；`takes` 缺省 1（1..=8）。返回 `{jobId, status, partsTotal, takesTotal, serviceUrl}`；提交失败直接报 `IO_ERROR`。服务地址：`service_url` > `YEBAN_SVS_URL` > `http://127.0.0.1:8000`；API key 只从 `YEBAN_SVS_API_KEY` 读；只支持 http；`dryRun` 只校验不提交。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::External,
        params: &[
            param(
                "parts",
                "array",
                true,
                "乐谱 part 数组 (至少 1 项), 每项 `{label, score, voice_id, model?, variant?, takes?, seeds?, options?}`; `score = {bpm, language?, notes: [{lyric, midi, start_s, dur_s, tie?, phoneme?}]}`; `lyric` 为 `''` 或 `'<SP>'` = 休止; `takes` 缺省 1 (1..=8); 未知 `model` 由服务端响亮拒绝",
            ),
            param(
                "service_url",
                "string",
                false,
                "SVS 服务地址（只支持 http）；缺省读 `YEBAN_SVS_URL` 环境变量，再缺省 `http://127.0.0.1:8000`",
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::IoError],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SVS-JOB",
        name: "svs_job",
        category: ToolCategory::Query,
        summary: "查 SVS 任务状态、取音频与回执（`want` 缺省 `status`）。`audio` 按 `part` + `take` 取单份 wav（不混音；失败或未完成 ⇒ `IO_ERROR`），给 `trackId` 时按 `yeban_import_audio` 落轨（`license` 必填且须在白名单），否则只返暂存路径。SoulX 按乐谱时钟贴轨（偏差 >100 ms 记入 `deviationWarnings`），VocalRender 按实测起点贴。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "job_id",
                "string",
                true,
                "SVS 任务 id（服务端生成的 16 位十六进制；本层只接受字母 / 数字 / `_` / `-`，防 URL 路径与暂存文件名越界）",
            ),
            param(
                "want",
                "string",
                false,
                "`status` | `audio` | `receipt`，缺省 `status`",
            ).with_default(ParamDefault::Str("status")),
            bounded_param(
                "part",
                "string",
                false,
                "`want=audio` 时必填：part label（服务端允许多遍歧义回落，但本工具⛔ 不替调用方猜是哪一遍）",
                None,
                Some(200),
            ),
            param(
                "take",
                "integer",
                false,
                "`want=audio` 时必填：遍号（0 起）",
            ),
            param(
                "trackId",
                "string",
                false,
                "`want=audio` 时可选：给了就把取回的 wav 落到该轨（26 字符 ULID）；不给只返回暂存路径",
            ),
            param(
                "startTick",
                "integer",
                false,
                "落轨时乐谱起点 tick（缺省 0；只在给了 `trackId` 时有效；SoulX 按此贴轨，VocalRender 在此基础上按实测首音节移位）",
            ).with_default(ParamDefault::Int(0)),
            bounded_param(
                "license",
                "string",
                false,
                "落轨时必填：资产许可标识（须在 `assets/samples/manifest.json` 白名单内，如 `CC0-1.0`；与 `yeban_import_audio` 同一条 MUST-GATE-014 判定，本工具不发明默认值）",
                Some(1),
                None,
            ),
            param(
                "gainDb",
                "number",
                false,
                "落轨时片段增益（dB，缺省 0.0；只在给了 `trackId` 时有效）",
            ).with_default(ParamDefault::Float(0.0)),
            param(
                "service_url",
                "string",
                false,
                "SVS 服务地址（只支持 http）；缺省读 `YEBAN_SVS_URL` 环境变量，再缺省 `http://127.0.0.1:8000`",
            ),
        ],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::EntityNotFound,
            ErrorCode::NoActiveProject,
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-LIST-PRESETS",
        name: "yeban_list_presets",
        category: ToolCategory::Query,
        summary: "列出可用的预制: 系统预制 (发行表) + 用户预制库。只读, 不要求活跃工程; `kind` 缺省 `all`; `instrument` 按乐器 slug 过滤; `query` 按 id/name/instrument 子串过滤; `sort` 排序 (default/name/nameDesc/kind/created)。响应 `presets[]` 每条给 `id` / `name` / `kind` / `instrument` / `scope` / `default` (该乐器的默认预制) 等; 坏文件逐条进 `skipped`, 不拦整个列表",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "kind",
                "string",
                false,
                "`system` | `user` | `all`（缺省 `all`）；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ).with_default(ParamDefault::Str("all")),
            bounded_param(
                "instrument",
                "string",
                false,
                "乐器 slug 过滤（内置零下载物理建模：`yeban-folk` 39 件民乐/唐乐、`yeban-modal` 含 7 件西方耦合引擎、`yeban-synth`、`yeban-drums`；或 SFZ 如 `salamander-grand`）；不给则不过滤",
                None,
                Some(200),
            ),
            param(
                "compact",
                "boolean",
                false,
                "Return compact rows omitting sends/macros/sampleStatus (default false)",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "query",
                "string",
                false,
                "Case-insensitive substring filter on id, name, or instrument",
                None,
                Some(200),
            ),
            bounded_param(
                "limit",
                "integer",
                false,
                "Maximum number of presets to return (1..=500)",
                Some(1),
                Some(500),
            ),
            bounded_param(
                "offset",
                "integer",
                false,
                "Number of matched presets to skip (default 0)",
                Some(0),
                Some(100_000),
            ).with_default(ParamDefault::Int(0)),
            param(
                "sort",
                "string",
                false,
                "排序: `default`（缺省发行表序）| `name` | `nameDesc` | `kind` | `created`（id 升序）; 其它值 ⇒ `INVALID_PARAMETER_RANGE`; 非缺省时响应回读 `sort`",
            ).with_default(ParamDefault::Str("default")),
        ],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-APPLY-PRESET",
        name: "yeban_apply_preset",
        category: ToolCategory::Edit,
        summary: "把预制应用到指定音轨（提案路径，`autoMerge:true` 当场落 main）：落成 `Preset: …` 设备、更新已有发送/宏位（超出跳过并报告）、乐器变更时写 `SetTrackSampler` 并更新 `track.preset`。`categories` 缺省全开（未知类名或对 AuxReturn/Master 套用 `instrument` ⇒ `INVALID_PARAMETER_RANGE`）；查无预制 ⇒ `ENTITY_NOT_FOUND`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId（26 字符 ULID）（⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址，见同名参数；三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            param(
                "presetId",
                "string",
                true,
                "预制标识（`sys:<乐器>:<名>` 或 `user:<ulid>`）；查不到 ⇒ `ENTITY_NOT_FOUND`",
            ),
            array_param(
                "categories",
                false,
                "应用类别（缺省 = 全部六类）：`instrument` / `strip` / `effects` / `sends` / `macros` / `mix`；未知类名 ⇒ `INVALID_PARAMETER_RANGE`",
                crate::tools::string_items,
            ).with_default(ParamDefault::StrList(&["instrument", "strip", "effects", "sends", "macros", "mix"])),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\\\"merge proposal {id}\\\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::IndexOutOfBounds,
            ErrorCode::EntityNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::NoActiveProject,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SAVE-PRESET",
        name: "yeban_save_preset",
        category: ToolCategory::Edit,
        summary: "把当前轨状态另存为一份用户预制：从轨上的 `Preset:` 设备收通道条与四件、从 `SendToAux` 边收发送、取轨宏数组，写进用户预制库，标识 `user:<ulid>`。不改工程、不动提交图谱；要进工程包须保存工程。`scope: \"track\"` 是处理/混音快照（设备链、发送、推子、声像、静音/独奏、宏），**不捕获**轨道颜色、自动化泳道、片段摆放与文件夹归属，回执 `notCaptured` 会逐项披露。名重复 ⇒ `CONFLICT`（`overwrite:true` 才覆盖）。单份超 64 KiB ⇒ 拒绝保存。`scope: \"instrument\"`（缺省）认轨上实际乐器：内置 synth/modal/drums 的 InternalInstrument 设备链、工厂 SFZ 与 setTrackSampler 绑定的自定义 SFZ（存原样路径+八度覆盖，apply 还原同一乐器；SFZ 文件消失时 apply 响亮报 presetSamplesMissing）；轨上无乐器（空轨/音频轨/总线轨）或宏指向未捕获设备 ⇒ `INVALID_PARAMETER_RANGE` 并说明替代路径。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "来源音轨 EntityId（26 字符 ULID）（与 `trackName` / `trackIndex` 三选一或并存）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "Target track name (alternative to trackId / trackIndex)",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "Target track 0-based index (alternative to trackId / trackName)",
            ),
            bounded_param(
                "name",
                "string",
                true,
                "预制显示名（非空、非纯空白、不含控制/零宽字符、最多 200 Unicode 码点，空/空白/控制字符 ⇒ `parameterMustBeNonEmpty`、超长 ⇒ `nameTooLong`；用户库内不得重名，除非 `overwrite: true`）",
                Some(1),
                Some(crate::domain::notes::MAX_DISPLAY_NAME_CHARS),
            ),
            param(
                "scope",
                "string",
                false,
                "`instrument`（乐器调优，缺省）| `track`（整轨处理/混音快照：设备链、发送、推子、声像、静音/独奏、宏；不含轨道颜色、自动化、片段、文件夹）；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
            ).with_default(ParamDefault::Str("instrument")),
            param(
                "overwrite",
                "boolean",
                false,
                "同名已存在时是否覆盖同一标识的文件（缺省 false = 响亮拒绝，不静默覆盖）",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "includeAutomation",
                "boolean",
                false,
                "可选 (缺省 false，仅 `scope: \"track\"`): 为 true 时把该轨自动化泳道（TrackVolume/TrackPan/DeviceParam/Macro/MidiCc）一并保存进预制并在应用时恢复",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "includeClips",
                "boolean",
                false,
                "可选 (缺省 false，仅 `scope: \"track\"`): 为 true 时把该轨摆放的 MIDI 片段与音符一并保存进预制并在应用时恢复",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
            ErrorCode::InvalidParameterRange,
            ErrorCode::NoActiveProject,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-PRESET-BYPASS",
        name: "yeban_preset_bypass",
        category: ToolCategory::Edit,
        summary: "开关一条轨的预制旁通 (提案路径): `bypassed:true` = 恢复 `previous` 快照 (通道条、四件、发送、宏), 只旁通处理、不换乐器; 没有快照 ⇒ 响亮拒绝。`bypassed:false` = 按当前 `preset_id` 重新应用该预制 (带 `cc` 段时重播初始 CC 种子)。缺省建提案; `autoMerge` 为真时当场落 main",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId（26 字符 ULID）（与 `trackName` / `trackIndex` 三选一或并存）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "Target track name (alternative to trackId / trackIndex)",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "Target track 0-based index (alternative to trackId / trackName)",
            ),
            param(
                "bypassed",
                "boolean",
                true,
                "true = 旁通（恢复应用前快照，含乐器绑定：应用前没绑采样器就清掉），false = 取消旁通（重新应用当前预制）",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\\\"merge proposal {id}\\\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::EntityNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::NoActiveProject,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SONG-OVERVIEW",
        name: "get_song_overview",
        category: ToolCategory::Query,
        summary: "只读返回整曲总览列式 JSON（或 `format:\"html\"` 单文件报告）与异常诊断摘要，字段见 outputSchema。数值全精度、不做十进制量化（与 query/render 同口径）：`song_meta.base_bpm` 与工程 `bpm` 逐位相等，`bar_series` 等派生指标原样透传分析值。`resolution` 缺省 `\"bar\"`（可选 `\"beat\"`），同会话同参数走缓存；`scoreOnly` 缺省 `true`（仅分析谱面、不要求 provider），传 `scoreOnly:false` 跑完整真实音频渲染与分析（未注入 provider ⇒ `CONFLICT` + `providerUnavailable`）。有未合并提案时 JSON 顶层附 `pendingProposals {count, proposalIds(有界), persisted, note}`、HTML 顶部带同口径提示（无提案时缺席；数值恒为主分支，未含提案）。谱面投影超过 65,536 个音符事件时仍返回显式 partial overview（`data.partial=true`、`data.projection` 报真实 `projectedNotes`/`cap`/`causes`/`hint`；未启用循环时原因点名 `placementTiling`，不误报循环展开；音频分析跳过并标 `audioUnavailable:true`）。工具名不带 `yeban_` 前缀。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            enum_param(
                "resolution",
                false,
                "时间分辨率：\"bar\"（缺省，一小节一行）或 \"beat\"（一拍一行）；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
                song_overview_resolutions,
            ).with_default(ParamDefault::Str("bar")),
            enum_param(
                "profile",
                false,
                "曲风预设档: 缺省 `default` (均衡流行摇滚); `orchestral` (管弦/原声叙事: 音区与和声权重调高); `electronic` (电子/律动: 响度与密度权重调高)。方差自适应: 某特征全曲标准差 σ ≤ 0.05 时该权重衰减 50% 并按比例重分配。其它值 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"unknownProfile\"`, `accepted:[\"default\",\"orchestral\",\"electronic\"]`)",
                song_overview_profiles,
            ).with_default(ParamDefault::Str("default")),
            param(
                "expected_levels",
                "object",
                false,
                "段落期望张力等级表: 对象, 键 = 段落名 (如 `Chorus`), 值 = 期望张力等级 1–5 的整数 (例 `{\"Chorus\": 5}`)。实际张力偏离期望带过远的小节进 `envelope_deviation` 异常。空对象 `{}` 合法 = 无标注。非对象 ⇒ 协议层拒绝; 对象内非整数值/越界等级 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"invalidExpectedLevels\"`)。等级只活在本次分析请求里, 不写工程",
            ).with_default(ParamDefault::EmptyObject),
            param(
                "include_png_path",
                "boolean",
                false,
                "是否返回 PNG 路径（缺省 false）。Phase 1 只接受参数、不产 PNG：给 true 时响应带 `pngPath: null` + 一句 Phase 2 说明（设计稿 §8.1）",
            ).with_default(ParamDefault::Bool(false)),
            enum_param(
                "format",
                false,
                "响应形态: `\"json\"` (缺省) 或 `\"html\"` (单文件自包含 HTML 报告字符串, 与 JSON 同一份数); 其它值 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"unknownFormat\"`); 与 `include_png_path:true` 同给 ⇒ 同码 (`reason:\"includePngPathRequiresJson\"`)",
                song_overview_formats,
            ).with_default(ParamDefault::Str("json")),
            param(
                "scoreOnly",
                "boolean",
                false,
                "只算谱面总览 (缺省 true, 与 app CLI 的 `--overview-score-only` 同一模式): true 时跳过整曲渲染与音频面分析, 只由谱面算出同构总览 —— 不要求宿主注入 provider；传 `scoreOnly:false` 执行完整真实音频渲染与分析。响应带 `scoreOnly:true` 与 `audioUnavailable:true`，并**省略**音频派生字段 `bar_series[].lufs_short` / `lufs_momentary_max` / `bands_tilted_db` 与 `structural_summary.dynamic_range_lu` (⛔ 哨兵值不冒充测量值；谱面派生字段照常完整)。谱面投影 >65,536 音符事件时（含 `scoreOnly:false`）返回 `partial:true` + `partialReason:\"noteProjectionCap\"` + `projection{projectedNotes,materializedNotes,cap,truncated,causes,hint,...}`，音频分析跳过；无循环启用时 `causes` 只含 `placementTiling`（不归咎循环）。HTML 模式顶部带「本次没有做音频分析」声明。同会话同参数（与 `scoreOnly:false` 同口径）复用缓存并在二次命中时返回 `cacheHit:true`；工程状态变化后缓存失效。`profile`/`expected_levels` 本模式下不参与计算 (仍被校验, 非法值照样响亮拒绝); 给了非缺省 `profile` 或非空 `expected_levels` 时响应 `warnings[]` 点名 `scoreOnlyParamsIgnored` + `ignoredParams` 并提示传 `scoreOnly:false` (HTML 顶部同款声明), ⛔ 不静默吞参",
            ).with_default(ParamDefault::Bool(true)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-OTCP-CORRECT",
        name: "yeban_correct_pitch",
        category: ToolCategory::LongTask,
        summary: "提交单声道音频片段到 OpenTune 做离线调性 snap（仅改音高），立即返回 `running` 任务并用 `yeban_correct_pitch_job` 轮询。立体声 ⇒ `otcpStereoUnsupported`，已挂外部 OpenTune 绑定 ⇒ `otcpDoubleCorrection`；`mode` 仅支持 `snapNotes`；`autoMerge` 缺省 false（仅提案），`predictOnly:true` 只返预测音符不交付；失败 ⇒ `RENDER_FAILED` 不落盘。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::External,
        params: &[
            param("trackId", "string", true, "目标音轨 id（26 字符 ULID）"),
            param(
                "clipId",
                "string",
                true,
                "目标音频片段 id（26 字符 ULID，`clip_pool` 的键）",
            ),
            param(
                "keyRoot",
                "integer",
                true,
                "目标调性根音 0–11（C=0）；越界 ⇒ `INVALID_PARAMETER_RANGE`",
            ),
            enum_bounded_param(
                "scale",
                true,
                "音阶名：`major` | `minor` | `chromatic` | `harmonicMinor` | `dorian` | `mixolydian` | `pentatonicMajor` | `pentatonicMinor`；其它值 ⇒ `INVALID_PARAMETER_RANGE`",
                correct_pitch_scales,
                None,
                Some(200),
            ),
            enum_param(
                "mode",
                false,
                "校正模式：`snapNotes`（缺省，v1 只执行它）；`regenerate` / `notesOnly` 须先探针验证，给了即 `INVALID_PARAMETER_RANGE`",
                correct_pitch_modes,
            ).with_default(ParamDefault::Str("snapNotes")),
            param("tuningHz", "number", false, "A4 频率 Hz，须在 [380, 480] 内（缺省 440；越界 ⇒ INVALID_PARAMETER_RANGE，dryRun 同样拒绝）").with_default(ParamDefault::Float(440.0)),
            param(
                "autoMerge",
                "boolean",
                false,
                "交付时是否立即合并提案（缺省 false：只出提案；true 时当场合并，像 `yeban_load_plugin`）",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "predictOnly",
                "boolean",
                false,
                "只预测不交付（缺省 false）：真跑一遍导入→F0→调音→读谱，只返回预测音符表，不导出、不交付；与通用 `dryRun` 不同（`dryRun` 只校验参数、不提交）",
            ).with_default(ParamDefault::Bool(false)),
            schema_param(
                "noteOps",
                "array",
                false,
                "`content.editNotes` 的 op 列表（JSON 原样透传；空 = 不做；干跑时只预测）；上限 1024 项，超限 `parameterTooManyItems` 整批拒绝",
                correct_pitch_note_ops_extra_schema,
            ).with_default(ParamDefault::EmptyList),
        ],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::NoActiveProject,
            ErrorCode::TrackNotFound,
            ErrorCode::ClipNotFound,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-OTCP-JOB",
        name: "yeban_correct_pitch_job",
        category: ToolCategory::Query,
        summary: "按 `job_id`（别名 `jobId`）查询音高校正任务状态（进程重启后仍可查）。`succeeded` 时返回音符表与测量读数并按提交时的 `autoMerge` 生成/合并换资产提案；`failed` 时原样返回 `error` 且不改动源片段。响应字段见 outputSchema。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[aliased_param(
            "job_id",
            true,
            "校正任务 id（提交时返回的 `job_id`；也接受 camelCase 别名 `jobId`，两者同给且不同值会响亮拒绝）",
            &["jobId"],
        )],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::EntityNotFound,
            ErrorCode::NoActiveProject,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::Busy,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-OTCP-NOTES",
        name: "yeban_correct_pitch_notes",
        category: ToolCategory::Query,
        summary: "读某片段最近一次校正的检测音符表（只读）。给 `trackId` + `clipId` 取该片段最近一次校正任务的音符表；给 `contentId` 取该 OpenTune 内容的任务音符表。返回 `{contentId, tuningHz, totalCount, notes:[…]}`。这是 OpenTune **检测到**的音符，不是夜半乐谱（探针会过分割，含短碎片）；无任务时报 `otcpNotesUnavailable`，⛔ 不返回空表。v1 不现算音符（须已有任务收据）。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "片段所属音轨 id（26 字符 ULID；与 `clipId` 成对给）",
            ),
            param(
                "clipId",
                "string",
                false,
                "目标片段 id（26 字符 ULID，`clip_pool` 的键；与 `trackId` 成对给）",
            ),
            param(
                "contentId",
                "string",
                false,
                "OpenTune 内容 id（在途任务的 `contentId`；与 `trackId`/`clipId` 二选一）",
            ),
        ],
        errors: &[
            ErrorCode::InvalidParameterRange,
            ErrorCode::IoError,
            ErrorCode::EntityNotFound,
            ErrorCode::NoActiveProject,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-MOVE-TRACK",
        name: "yeban_move_track",
        category: ToolCategory::Edit,
        summary: "移动音轨在显示顺序里的位置（`Op::MoveTrack` 的 MCP 出口；提案路径，`autoMerge` 可一次调用落 main）。`newIndex` 是显示顺序里的绝对位置（0..=显示轨数-1，不含主总线）；`oldIndex` 由服务端从当前文档读，调用方不传。等于现位置即 `INVALID_PARAMETER_RANGE`（无操作不建提案），主总线即 `CONFLICT`，越界即 `INDEX_OUT_OF_BOUNDS`。带 folder_id 的文件夹轨移动时整棵子树作为连续块一起移动；trackOrder 逆序/拆散子树会以 INVALID_PARAMETER_RANGE(reason: invalidTreeOrder) 拒绝；moves[] 项只接受 trackId/trackName/trackIndex/newIndex，未知键按 JSON-RPC -32602 unknownParam 响亮拒绝。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "被移动的音轨 EntityId（26 字符 ULID）（⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址，见同名参数；三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "要移动的音轨在显示顺序里的位置（源轨，与 `newIndex` 同一标尺，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份",
            ),
            param(
                "newIndex",
                "integer",
                false,
                "移动后在显示顺序里的位置（0..=显示轨数-1，不含主总线；单轨移动时必填，与 `moves`/`trackOrder` 互斥）",
            ),
            param(
                "moves",
                "array",
                false,
                "Batch sequential moves: array of `{trackId|trackName|trackIndex, newIndex}`; unknown keys in items are rejected with -32602 unknownParam. Folder roots move their whole subtree block. Mutually exclusive with single-track fields and `trackOrder`. Committed in one proposal/undo step.",
            ),
            param(
                "trackOrder",
                "array",
                false,
                "Full target display order: array of track IDs/names (non-master tracks, exact permutation). Parent must precede descendants and each folder subtree must be contiguous, otherwise rejected with INVALID_PARAMETER_RANGE(reason: invalidTreeOrder). Mutually exclusive with single-track fields and `moves`. Committed in one proposal/undo step.",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true`。",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\\\"merge proposal {id}\\\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::IndexOutOfBounds,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-COMPARE-SNAPSHOT",
        name: "compare_song_snapshots",
        category: ToolCategory::Query,
        summary: "返回两版 Songmap 快照的 A/B Diff: 逐小节差值 (Δ = B − A, 全精度口径与 `get_song_overview` 同) + 新增/删除小节 + 异常与重复条目的增减 + 结构摘要变化。快照 = `get_song_overview` 的 `data` 原样: 先取修改前快照 A, 改谱后再取当前版 B, 两份原样传进来。只比小节级: 任一快照含拍级行 ⇒ `INVALID_PARAMETER_RANGE` (`reason:\"snapshotMismatch\"`); 两版 `schema_version`/`band_definitions_hz` 不等 ⇒ 同码; 两版 `project_id` 不等或任一缺失 ⇒ 同码 (`field:\"project_id\"`, 无法证明同一工程时一律拒绝); 快照形状非法 ⇒ 同码 (`reason:\"invalidSnapshot\"`)。快照自带或当前会话有未合并提案时顶层附 `pendingProposals {snapshotA?, snapshotB?, current?, note}`（Diff 数值只含主分支快照、未含提案；无提案时缺席）。只读: 不要求活跃工程、不改工程、不落盘。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            param(
                "snapshot_a",
                "object",
                true,
                "修改前的快照：`get_song_overview` 的 `data`（`SongOverview`，schema 1.1）原样；非对象 ⇒ 协议层 `-32602`（注册表类型先拒），形状非法 ⇒ `INVALID_PARAMETER_RANGE`（`reason: \"invalidSnapshot\"`）",
            ),
            param(
                "snapshot_b",
                "object",
                true,
                "当前版的快照：`get_song_overview` 的 `data`（`SongOverview`，schema 1.1）原样；与 `snapshot_a` 同口径（版本 / 频段定义 / 小节级）",
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-PHASE-ALIGN-AUTO",
        name: "yeban_auto_align_tracks",
        category: ToolCategory::Edit,
        summary: "自动相位对齐：对两轨 solo 渲染做归一化互相关，测延时 `lagSamples` 并经提案路径给先到轨施加正延时（反相时翻目标轨极性）。`apply` 缺省 true（false 只测不写），`autoMerge` 缺省 false；|ρ| < 0.3 ⇒ `lowCorrelation`，超 ±4800 采样 ⇒ `compensationOutOfRange`；未注入 provider ⇒ `CONFLICT` + `providerUnavailable`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "referenceTrackId",
                "string",
                true,
                "基准轨 EntityId（26 字符 ULID）；时间锚点：补偿只延时先到的轨，基准轨是被对齐的参照",
            ),
            param(
                "targetTrackId",
                "string",
                true,
                "目标轨 EntityId（26 字符 ULID）；须与基准轨不同，相同 ⇒ `INVALID_PARAMETER_RANGE` + `sameReferenceAndTarget`；音轨不存在 ⇒ `TRACK_NOT_FOUND`",
            ),
            param(
                "maxLagMs",
                "number",
                false,
                "最大搜索延时（毫秒，缺省 50；须 > 0 且折算 ≤ 4800 采样；越界 ⇒ `INVALID_PARAMETER_RANGE` + `maxLagOutOfRange`）",
            ).with_default(ParamDefault::Float(50.0)),
            param(
                "apply",
                "boolean",
                false,
                "缺省 true = 有补偿时建提案；false = 只测量、不建提案（响应仍带完整测量字段，`applied: false`）",
            ).with_default(ParamDefault::Bool(true)),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]：缺省 false = 只建提案；true = 同一次调用内背靠背执行既有的合并实现（与 `yeban_edit_notes` 同一条纪律）",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]：`autoMerge` 合并提交的信息，只随 `autoMerge:true` 生效；缺省同手动合并的既有缺省",
                None,
                Some(2000),
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-DRUM-GENERATE",
        name: "yeban_generate_drum_pattern",
        category: ToolCategory::Edit,
        summary: "按 54 种内置风格与乐句角色生成鼓型并落成 MIDI 片段（提案路径，`autoMerge` 可直接落 main），同参数同 `seed` 逐字节复现。`trackId` 缺省时新建鼓轨，目标轨无音源时按风格族装默认鼓组；未知风格 ⇒ `STYLE_NOT_FOUND`（附 `availableStyles`）；响应字段见 outputSchema。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "style",
                "string",
                true,
                "风格预置 id（出厂 54 个：trap/drill/phonk/lofi/boombap/afro-house/guofeng-pop/kpop/house/techno/edm/pop/rock/jazz/funk/city-pop/rnb/hiphop/pluggnb/amapiano/melodic-techno/rage/tech-house/speed-garage/bedroom-pop/anison/jersey-club/baile-funk/reggaeton/afrobeats/drum-and-bass/dubstep/future-bass/hyperpop/mandopop-ballad/indie-rock/synthwave/emo-trap/uk-garage/jungle/trance/hard-techno/neo-soul/g-funk/dream-pop/slap-house/nu-disco/bossa-nova/vinahouse/chinese-slow-shake/vocaloid-rock/three-step/march/orchestral-percussion）；不存在 ⇒ STYLE_NOT_FOUND",
            ),
            enum_param(
                "loop",
                false,
                "乐句角色（缺省 main_a）：intro 引子、main_a 主循环甲、main_b 主循环乙、sparse 简版、busy 繁版、breakdown 间奏、drop 高潮、fill_phrase 过门乐句。",
                || {
                    yeban_theory::DrumLoopRole::ALL
                        .iter()
                        .map(|role| role.as_str().to_owned())
                        .collect()
                },
            ).with_default(ParamDefault::Str("main_a")),
            param(
                "trackId",
                "string",
                false,
                "目标音轨 EntityId（26 字符 ULID）；缺省 = 新建一条鼓轨（含到主总线的路由）；音轨不存在 ⇒ TRACK_NOT_FOUND",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "Target track name (alternative to trackId / trackIndex)",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "Target track 0-based index (alternative to trackId / trackName)",
            ),
            param(
                "complexity",
                "integer",
                false,
                "复杂度 0..=100（缺省 50）：<34 只出核心层、34..=66 加标准层、>=67 全层 + 军鼓鬼音（种子驱动）；越界 ⇒ INVALID_PARAMETER_RANGE",
            ).with_default(ParamDefault::Int(50)),
            param(
                "intensity",
                "integer",
                false,
                "强度 0..=100（缺省 80）：力度缩放（100 = 预置原力度，0 = 压到 55%）；越界 ⇒ INVALID_PARAMETER_RANGE",
            ).with_default(ParamDefault::Int(80)),
            param(
                "swingPermille",
                "integer",
                false,
                "摇摆千分比 500..=1000（500 = 平直）；缺省 = 风格预置定值；越界 ⇒ INVALID_PARAMETER_RANGE",
            ),
            param(
                "seed",
                "integer",
                false,
                "生成种子（缺省 0）：同种子 + 同参数 ⇒ 片段逐字节一致；驱动鬼音层",
            ).with_default(ParamDefault::Int(0)),
            param(
                "bars",
                "integer",
                false,
                "生成小节数 1..=16（缺省 4；预置 pattern 循环取用）；越界 ⇒ INVALID_PARAMETER_RANGE",
            ).with_default(ParamDefault::Int(4)),
            param(
                "fill",
                "boolean",
                false,
                "缺省 true = 在结尾使用过门乐句；选择 fill_phrase 时直接生成过门乐句；false = 全程主 pattern",
            ).with_default(ParamDefault::Bool(true)),
            param("startTick", "integer", false, "摆放起始 tick（缺省 0）").with_default(ParamDefault::Int(0)),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006]",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "[ADR-0029]: 缺省 false = 逐字节不变 (只建提案, `pendingMerge:true`)。true = 同一次调用内背靠背执行既有的 `yeban_merge_proposal` 合并实现, 响应 = 提案回执 ⊕ 合并回执",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "[ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\\\"merge proposal {id}\\\"`",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::StyleNotFound,
            ErrorCode::TrackNotFound,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-LOGIC",
        name: "yeban_export_logic",
        category: ToolCategory::Edit,
        summary: "把活跃工程原子导出为 Logic Pro `.logicx` bundle（缺后缀自动补齐），响应字段见 outputSchema。落点被普通文件/目录冲突 ⇒ `INVALID_PARAMETER_RANGE` 不落盘；须启用 `experimental-logic-export`，否则回 `RENDER_FAILED` + `featureNotCompiled`；`dryRun` 仅返回实测字节与损失表。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "`.logicx` bundle 目录；缺后缀时自动补（已有 `.logicx` 不重复加）。已存在但不是目录 ⇒ `INVALID_PARAMETER_RANGE`（notADirectory）；父级不是目录 ⇒ 同样拒绝；不存在时在写盘时创建（dryRun 不创建）",
                None,
                Some(1024),
            ),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite existing files inside the target .logicx bundle (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-EXPORT-ALS",
        name: "yeban_export_als",
        category: ToolCategory::Edit,
        summary: "把活跃工程原子导出为 Ableton Live `.als`（Gzip XML），响应字段见 outputSchema。`path` 为目录或父目录不存在时拒绝落盘（不自动建父目录）；须启用 `experimental-als-export`，否则回 `RENDER_FAILED` + `featureNotCompiled`；`dryRun` 仅返回实测字节与损失表。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "`.als` 文件落点。目标是目录 ⇒ `INVALID_PARAMETER_RANGE`（targetIsDirectory）；父级不是目录 ⇒ `INVALID_PARAMETER_RANGE`；父目录不存在 ⇒ `IO_ERROR`（parentDirectoryMissing）；已存在文件默认拒绝覆盖（传 `overwrite: true` 才覆盖）",
                None,
                Some(1024),
            ),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-RENDER-MASTER-START",
        name: "yeban_render_master_start",
        category: ToolCategory::LongTask,
        summary: "启动**异步**母带渲染并立即返回 `renderId`；入队即返（主线程只做 O(1) 登记＋资产快照 Arc 引用计数，不复制资产字节、不等待渲染/队列）。默认渲染并发=1（FIFO，串行等价）：单条渲染内部已用满可用并行度，多条并发互相争核只会让批量总墙钟劣于串行；响应带 `queue{limit,running,queued,position}`（默认 limit=1，position 0=下一个放行），排队时 `phase=queued`；排队中或运行中（`master`/`contributions`/`writing`）均可用 `yeban_render_master_cancel` 取消，取消后不落盘。参数与 `yeban_render_master` 一致，但**不支持 `outputs[]` 批量导出**：异步 start 传 outputs 响亮拒 `INVALID_PARAMETER_RANGE` / `renderOutputsAsyncUnsupported`（批量走同步 `yeban_render_master`，⛔ 不静默忽略）；后台执行同一份 `render::build` ＋ 原子落盘，`done` 的 `result` 与同步渲染同路径、同 `sha256` / `masterDigest`。⭐ `contributions:true` 成本 = 1 次基线 ＋ 每条未静音非 master 轨各 1 次额外整曲渲染（`1 + N`），启动响应与状态查询都带 `contributions.extraRenders` / `mode` / `costNote`，阶段 `master` → `contributions` → `writing`。客户端超时后用 `yeban_render_master_status` 续查，⛔ 不靠 timeout 猜。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: RENDER_MASTER_PARAMS,
        errors: &[
            ErrorCode::RenderFailed,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-RENDER-MASTER-STATUS",
        name: "yeban_render_master_status",
        category: ToolCategory::Query,
        summary: "按 `renderId` 查询异步母带渲染：`state` = `rendering` / `done` / `failed` / `cancelled`，`phase` = `queued` / `master` / `contributions` / `writing` / `done` / `failed` / `cancelled`，带 `queue{limit,running,queued,position}` 队列深度（position=null 表示不在队）、`phaseHistory` 与真实 `progress`（`doneFrames`/`totalFrames`/`ratio`/`percent`）。`done` 时 `result` 缺省为**瘦身摘要**（保留 `path`/`format`/`sampleRate`/`channels`/`frames`/`durationSeconds`/`bytes`/`sha256`/`masterDigest`/`rendered`/`renderedAtUnixMs`，并显式带 `resultSlim:true`、`resultCharsFull` 与 `resultHint`，不静默丢信息）；传 `includeResult:true` 返回与同步 `yeban_render_master` 同形的完整 `result`（含 `sources`/`audio`/`automation` 等）。`failed` 时 `reason` 带 `code`/`message`/`data`/`correctiveHint`；`cancelled` 表示排队中或运行中被 `yeban_render_master_cancel` 取消且未落盘（reason.data.wasQueued 区分）。`contributions.enabled:true` 时带 `mode:\"perTrackRerender\"`、`extraRenders`、`tracksCompleted/tracksTotal`、`currentTrack` 与成本说明。未知 `renderId` ⇒ `ENTITY_NOT_FOUND` + `reason:\"renderNotFound\"` + `knownRenderIds`，⛔ 不静默等待。未合并提案恒披露：`pendingProposals{count,proposalIds,countAtRenderStart,appearedAfterRenderStart}` + `warnings[kind=pendingProposals]` 按查询时当前 open 集合（启动后新增提案未进本次渲染同样披露，`appearedAfterRenderStart:true`）；启动时有、查询时已全部合并或拒绝时 count=0、proposalIds 为空，启动集合只在 `proposalIdsAtRenderStart` 并标 `resolvedAfterRenderStart:true`，nextStep 只提示重新渲染；启动与查询时均无未合并提案时不出现。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            bounded_param(
                "renderId",
                "string",
                true,
                "`yeban_render_master_start` 返回的任务身份（ULID 字符串）；未知 id 响亮失败",
                None,
                Some(256),
            ),
            param(
                "includeResult",
                "boolean",
                false,
                "仅 `done` 态生效：false（缺省）返回瘦身 result 摘要以降低轮询成本；true 返回完整 result（与同步 yeban_render_master 的 data 同形）",
            ),
        ],
        errors: &[ErrorCode::EntityNotFound],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-RENDER-MASTER-CANCEL",
        name: "yeban_render_master_cancel",
        category: ToolCategory::Edit,
        summary: "取消排队中或运行中的异步母带渲染任务：排队中（`phase=queued`）从 FIFO 队列撤销票据；运行中（`phase=master`/`contributions`/`writing`）置协作取消令牌、停止后台渲染并清理临时文件；两者都进入 `state=cancelled` / `phase=cancelled` 终态，保证不创建/覆盖输出文件（`fileWritten:false`），`yeban_render_master_status` 可继续查询该终态（`wasQueued`/`wasRunning`/`phaseBefore` 区分取消时阶段）。已完成/失败/已取消的终态返回 `CONFLICT` + `reason:\"renderAlreadyTerminal\"`；已进入最终原子发布窗口返回 `CONFLICT` + `reason:\"renderAlreadyCommitting\"`；未知 `renderId` ⇒ `ENTITY_NOT_FOUND` + `reason:\"renderNotFound\"`。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::SessionState,
        params: &[bounded_param(
            "renderId",
            "string",
            true,
            "要取消的渲染任务身份（`yeban_render_master_start` 返回的 ULID 字符串）；未知 id 响亮失败",
            None,
            Some(256),
        )],
        errors: &[ErrorCode::EntityNotFound, ErrorCode::Conflict],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-FREEZE-TRACK",
        name: "yeban_freeze_track",
        category: ToolCategory::Edit,
        summary: "冻结一条轨并走既有烘焙渲染旁路（`Op::SetTrackFrozen` 的 MCP 出口；冻结 S4）。`oldFrozen` 由服务端从当前工程读，调用方不传；重复冻结 ⇒ `CONFLICT` + `reason:\"alreadyFrozen\"` + `hint:\"call yeban_unfreeze_track first\"`。缺省建提案（回执顶层带 `proposalId`，`structuredContent` 同带；`yeban_list_proposals` 的 `proposals` 条目数组可对照），`autoMerge:true` 可同次合并落工程；冻结后只接受混音（mute/solo、音量/声相/发送增益参数）、改名/颜色/文件夹/武装与解冻操作，内容编辑会被模型拒绝。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "要冻结的音轨 EntityId（26 字符 ULID）；不存在 ⇒ TRACK_NOT_FOUND（与 `trackName` / `trackIndex` 三选一或并存）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "Target track name (alternative to trackId / trackIndex)",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "Target track 0-based index (alternative to trackId / trackName)",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷（审查用途），缺省 false",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "缺省 false = 只建提案；true = 同次调用合并落工程",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "`autoMerge:true` 时的合并提交信息",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-UNFREEZE-TRACK",
        name: "yeban_unfreeze_track",
        category: ToolCategory::Edit,
        summary: "解冻一条轨，恢复实时渲染（`Op::SetTrackFrozen` 的 MCP 出口；冻结 S4）。`oldFrozen` 由服务端从当前工程读，调用方不传；对未冻结的轨解冻 ⇒ `CONFLICT` + `reason:\"notFrozen\"` + `hint` 点名先合并冻结提案（`yeban_merge_proposal`，或 `autoMerge:true` 重发 freeze）。落盘归一为 `frozen: None`（未冻结），工程字节回到默认形状。缺省建提案，`autoMerge:true` 可同次合并落工程。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param(
                "trackId",
                "string",
                false,
                "要解冻的音轨 EntityId（26 字符 ULID）；不存在 ⇒ TRACK_NOT_FOUND（与 `trackName` / `trackIndex` 三选一或并存）",
            ),
            bounded_param(
                "trackName",
                "string",
                false,
                "Target track name (alternative to trackId / trackIndex)",
                None,
                Some(200),
            ),
            param(
                "trackIndex",
                "integer",
                false,
                "Target track 0-based index (alternative to trackId / trackName)",
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷（审查用途），缺省 false",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "缺省 false = 只建提案；true = 同次调用合并落工程",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "`autoMerge:true` 时的合并提交信息",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::TrackNotFound,
            ErrorCode::Conflict,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-CLEANUP-UNUSED-ASSETS",
        name: "yeban_cleanup_unused_assets",
        category: ToolCategory::Edit,
        summary: "未引用资产读数与清理（2016847）：池里有字节、但工程与可解析历史都不引用的资产清单（count/totalBytes/items[{hash,name,bytes,indexed}]，与 yeban_query_project 的 unreferencedAssets 同口径）。confirm 缺省 false 只列清单不删；confirm:true 提交 Op::RemoveAsset 移除索引并把池字节移出会话池（保存不再写出，引用资产不动），字节进会话 retired 暂存，撤销清理可恢复索引与字节。无未引用资产时 confirm:true 也是空操作 applied:false。applied:true 时回执 dirty:true，删除靠保存写容器持久化，未保存前仅会话内生效。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[param(
            "confirm",
            "boolean",
            false,
            "显式确认清理；缺省 false 只列清单",
        ).with_default(ParamDefault::Bool(false))],
        errors: &[ErrorCode::NoActiveProject, ErrorCode::Conflict],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-IMPORT-BEATS",
        name: "yeban_import_beats",
        category: ToolCategory::Edit,
        summary: "导入外部 beat 时间戳文件（.csv / beats.json）生成速度图提案（2019669）：单一速度写 bpm，变速写速度点，走既有提案机制；坏文件响亮报错，工程不动。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "源 beat 文件磁盘路径（.csv 每行一个秒级时间戳，或 beats.json）",
                None,
                Some(1024),
            ),
            param(
                INCLUDE_OPS_PARAM,
                "boolean",
                false,
                "是否回传完整 op 载荷（审查用途），缺省 false",
            ).with_default(ParamDefault::Bool(false)),
            param(
                "autoMerge",
                "boolean",
                false,
                "缺省 false = 只建提案；true = 同次调用合并落工程",
            ).with_default(ParamDefault::Bool(false)),
            bounded_param(
                "mergeCommitMessage",
                "string",
                false,
                "`autoMerge:true` 时的合并提交信息",
                None,
                Some(2000),
            ),
        ],
        errors: &[
            ErrorCode::NoActiveProject,
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
            ErrorCode::Conflict,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-SLICE-AUDIO",
        name: "slice_audio",
        category: ToolCategory::Edit,
        summary: "把一段 WAV 按 onset（或显式 cuts 切点）切成采样器切片 WAV + SFZ（2019866）：与 CLI --slice-audio 同一实现（yeban-sample-edit），变形 transform 词表 none|tape:<0.25..=4>|shift:<-1200..=1200>|stretch:<0.25..=4>，根音 baseKey 缺省 60 逐片 +1；坏输入响亮报错、不留部分产物。工具名不带 yeban_ 前缀。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "源 WAV 磁盘路径（256 MiB 门，超限拒绝不截断）",
                None,
                Some(1024),
            ),
            bounded_param(
                "outDir",
                "string",
                true,
                "切片输出目录（会创建，含父目录）；切片 WAV 与同名 .sfz 落在此处",
                None,
                Some(1024),
            ),
            bounded_param(
                "transform",
                "string",
                false,
                "变形规格（缺省 none）：none | tape:<0.25..=4> 变速变调 | shift:<-1200..=1200> 移调音分 | stretch:<0.25..=4> 拉伸；与 CLI --slice-transform 同词表，非法规格响亮拒绝",
                None,
                Some(64),
            ).with_default(ParamDefault::Str("none")),
            param(
                "baseKey",
                "integer",
                false,
                "第 0 片根音（MIDI 0..=127，缺省 60 = C4，逐片 +1；根音+片数超 127 响亮拒绝）",
            ).with_default(ParamDefault::Int(60)),
            array_param_extra(
                "cuts",
                false,
                "显式切点（秒，数组）：给定时覆盖 onset 检测；须有限、> 0、< 总时长且严格递增（换算到采样帧不得重合）；乱序/重复/退化切点响亮拒绝（不静默排序或去重）；不可与 mode/thresholdDb/minGapMs/minSilenceMs 同时给；上限 1024 项（超限 parameterTooManyItems 整批拒绝）",
                number_items,
                slice_cuts_extra_schema,
            ),
            param(
                "minGapMs",
                "number",
                false,
                "onset 检测最小切点间隔（毫秒，缺省 80；仅 onsets 模式，与 cuts 或非 onsets 模式同给会响亮拒绝）",
            ).with_default(ParamDefault::Float(80.0)),
            param(
                "thresholdDb",
                "number",
                false,
                "onset 检测绝对底线（dBFS，缺省 -50；与 cuts 同给会响亮拒绝）",
            ).with_default(ParamDefault::Float(-50.0)),
            bounded_param(
                "mode",
                "string",
                false,
                "onsets | stripSilence | trimSilence (default onsets)",
                None,
                Some(32),
            ).with_default(ParamDefault::Str("onsets")),
            param(
                "minSilenceMs",
                "number",
                false,
                "Min silence ms for strip/trim (default 120; 仅 stripSilence/trimSilence 生效，与 cuts 同给会响亮拒绝)",
            ).with_default(ParamDefault::Float(120.0)),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite existing slice WAV/SFZ files (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-POLISH-VOCAL",
        name: "polish_vocal",
        category: ToolCategory::Edit,
        summary: "人声精修：读 WAV 混单声道，噪声门/气口/逐音符 EQ，写 32 位浮点 WAV。源 WAV 上限 1280 MiB（覆盖 45 分钟 48 kHz 立体声 float32），超限 inputTooLarge 拒绝；长章按章切分。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::Disk,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "源 WAV 磁盘路径（polish_vocal 上限 1280 MiB = 1,342,177,280 字节；45 分钟 48 kHz 立体声 float32 约 1,036,800,044 字节在限内；超过上限响亮 inputTooLarge 拒绝、不静默截断；更长章节请先按章切分（每段 ≤45 分钟）逐段 polish 再拼接；多声道混单声道处理）",
                None,
                Some(1024),
            ),
            bounded_param(
                "outPath",
                "string",
                true,
                "输出 WAV 路径（父目录会创建；临时文件 + 改名落盘）",
                None,
                Some(1024),
            ),
            param(
                "gateThresholdDb",
                "number",
                false,
                "噪声门开门阈值（dBFS，-80..=0，缺省 -40；其余门参数取器件缺省）",
            ).with_default(ParamDefault::Float(-40.0)),
            param(
                "denoiseStrength",
                "number",
                false,
                "Spectral denoise strength 0..=1 (optional)",
            ),
            array_param_extra(
                "breathGaps",
                false,
                "气口/呼吸候选区间 [[startS, endS], ...]（秒；缺省空 = 只做门 + EQ；上限 4096 项，超限 parameterTooManyItems 整批拒绝）",
                breath_gap_items,
                polish_breath_gaps_extra_schema,
            ).with_default(ParamDefault::EmptyList),
            array_param_extra(
                "notes",
                false,
                "逐音符精修读数 [{preS, vopS, offS, anchored, confidence, f0MedianHz, hnrDb}]（秒/Hz；缺省空；上限 4096 项，超限 parameterTooManyItems 整批拒绝）",
                refined_note_items,
                polish_notes_extra_schema,
            ).with_default(ParamDefault::EmptyList),
            array_param_extra(
                "noteEqBands",
                false,
                "逐音符 EQ 条目 [{noteIndex, centerHz, gainDb, q}]（noteIndex 指 notes 下标；缺省空；上限 1024 项，超限 parameterTooManyItems 整批拒绝）",
                note_eq_band_items,
                polish_note_eq_bands_extra_schema,
            ).with_default(ParamDefault::EmptyList),
            param(
                "overwrite",
                "boolean",
                false,
                "Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists)",
            ).with_default(ParamDefault::Bool(false)),
        ],
        errors: &[
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-AUDIO-TO-MIDI",
        name: "audio_to_midi",
        category: ToolCategory::Query,
        summary: "音频转 MIDI 音符表（只读，2019866）：读 WAV 混单声道，按粗 onset 逐段提取基频/起止/力度，返回 960 PPQ 量化音符（startTick/durationTicks/pitch/velocity/confidence）；不写文件、不改工程。工具名不带 yeban_ 前缀。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ReadOnly,
        params: &[
            bounded_param(
                "path",
                "string",
                true,
                "源 WAV 磁盘路径（256 MiB 门；多声道混单声道提取）",
                None,
                Some(1024),
            ),
            param(
                "bpm",
                "number",
                false,
                "量化速度（BPM，须有限且 > 0，缺省 120；tick = 秒 * bpm/60 * 960）",
            ).with_default(ParamDefault::Float(120.0)),
            array_param_extra(
                "onsets",
                true,
                "粗 onset 时刻（秒，数组，升序）：逐段在其邻域内精修起止与基频；空数组响亮拒绝；上限 1024 项（超限 parameterTooManyItems 整批拒绝）",
                number_items,
                audio_to_midi_onsets_extra_schema,
            ),
        ],
        errors: &[
            ErrorCode::FileNotFound,
            ErrorCode::IoError,
            ErrorCode::InvalidParameterRange,
        ],
    },
    ToolSpec {
        spec_id: "MCP-TOOL-EXT-GENRE-RECIPE",
        name: "yeban_genre_recipe",
        category: ToolCategory::Edit,
        summary: "曲风制作配方查询/应用（53 条 GENRE_SOUND_RECIPES 的 MCP 出口，ISS-MY85BQPD-676A8B）：`action:list` 只读返回全部/过滤配方（genreId/nameZh/bpmRange/grooveId/synthPreset/bass808Preset/productionTip）；`action:apply` 把指定 recipeId 的推荐 BPM 中值与命名起步音轨以可撤销提交写入当前活跃工程（需有活跃工程，返回 applied/bpm/previousBpm/trackId/recipe/warnings/pendingProposals；覆盖 BPM 与重复起步轨进 warnings，dryRun 预览如实报 projectChanges/commitCountAfter）。未知 recipeId 返回 INVALID_PARAMETER_RANGE + availableRecipeIds 引导。",
        scope: Scope::AppAdmin,
        side_effect: SideEffect::ProjectState,
        params: &[
            param("action", "string", false, "`list`（缺省）或 `apply`").with_default(ParamDefault::Str("list")),
            bounded_param(
                "recipeId",
                "string",
                false,
                "曲风配方 ID（apply 必填；先 action:list 查看）",
                None,
                Some(120),
            ),
            bounded_param(
                "query",
                "string",
                false,
                "list 时按 genreId/nameZh 子串过滤",
                None,
                Some(200),
            ),
        ],
        errors: &[ErrorCode::InvalidParameterRange, ErrorCode::NoActiveProject],
    },
];

/// 按名查找工具（`const` 数组上的线性查找；62 个元素，无需哈希表）。
#[must_use]
pub fn tool(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.name == name)
}

/// 按规范 ID 查找工具。
#[must_use]
pub fn tool_by_spec_id(spec_id: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.spec_id == spec_id)
}

/// 工具名清单，规范顺序。
#[must_use]
pub fn tool_names() -> Vec<&'static str> {
    TOOLS.iter().map(|spec| spec.name).collect()
}

/// 规范 ID 清单，规范顺序。
#[must_use]
pub fn spec_ids() -> Vec<&'static str> {
    TOOLS.iter().map(|spec| spec.spec_id).collect()
}

/// 某个错误码在工具表格里被哪些工具声明。
#[must_use]
pub fn tools_declaring(error: ErrorCode) -> Vec<&'static str> {
    TOOLS
        .iter()
        .filter(|spec| spec.errors.contains(&error))
        .map(|spec| spec.name)
        .collect()
}

/// `tools/list` 显式分页时的默认页大小（T-FIX-832 / T-FIX-1738）。
pub const TOOLS_LIST_PAGE_SIZE: usize = 5;

/// `tools/list` 分页游标的前缀（不透明串：客户端只应原样回传，不得解析）。
const TOOLS_LIST_CURSOR_PREFIX: &str = "tools-list:";

/// 工具级描述的字符上限（T-FIX-2006324）：最长的几条 summary 把历史实现细节
const TOOL_DESCRIPTION_MAX_CHARS: usize = 140;

/// 最终 description（含固定后缀与 build note）的字符上限
/// （T-FIX-2016924 / ISS-MXJV8OHK-FABF07）：常见 MCP 客户端对 tool
/// description 有 1024 字符上限，超限会被客户端截断。
const TOOL_DESCRIPTION_FINAL_MAX_CHARS: usize = 1024;

/// 每条最终 description 末尾的固定后缀，长度计入上限预算。
const TOOL_DESCRIPTION_SUFFIX: &str = "\n\n读 `data`；错误读 `result.error` 与 `data.nextStep`。";

/// 工具级摘要的逐字保留标记：命中标记的句子不得被截断丢弃
/// （判据按这些句子钉契约）。标记只保护所在句子，不再豁免整段截断
/// （T-FIX-2016924：旧口径整段保留使 `yeban_edit_notes` 达 1451 字符）。
const TOOL_DESCRIPTION_KEEP: [&str; 8] = [
    "stdio 活跃工程每进程独立",
    "形态 B",
    "engineUnavailable",
    "没有裸 `seed`",
    "未合并提案随工程容器落盘",
    "本调用永远写入隔离提案分支",
    "直接提交",
    "官方 nightly/release 默认档已含",
];

/// 按句末标点切分摘要，标点保留在句尾；无标点的尾巴自成一句。
fn split_description_sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0;
    for (index, ch) in text.char_indices() {
        if matches!(ch, '。' | '；' | '！' | '？' | '\n') {
            let end = index + ch.len_utf8();
            sentences.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        sentences.push(&text[start..]);
    }
    sentences
}

/// 把摘要压进 `budget` 字符（后缀与 build note 已由调用方扣除）。
/// 命中 KEEP 标记的句子逐字保留；其余句子按原序整句装入剩余预算，
/// 装不下的丢弃并以 `…` 标明。未命中标记时维持旧口径：
/// 不超过 [`TOOL_DESCRIPTION_MAX_CHARS`] 整段保留，否则截断加 `…`。
fn compact_tool_description(text: &str, budget: usize) -> String {
    let is_key = |sentence: &str| {
        TOOL_DESCRIPTION_KEEP
            .iter()
            .any(|marker| sentence.contains(marker))
    };
    if !is_key(text) {
        if text.chars().count() <= TOOL_DESCRIPTION_MAX_CHARS {
            return text.to_owned();
        }
        return format!(
            "{}…",
            text.chars()
                .take(TOOL_DESCRIPTION_MAX_CHARS.min(budget.saturating_sub(1)))
                .collect::<String>()
        );
    }
    if text.chars().count() <= budget {
        return text.to_owned();
    }
    let sentences = split_description_sentences(text);
    let key_chars: usize = sentences
        .iter()
        .filter(|sentence| is_key(sentence))
        .map(|sentence| sentence.chars().count())
        .sum();
    // 预留 1 字符给省略号；关键句本身超预算时也硬截断，上限不可破。
    let rest_budget = budget.saturating_sub(key_chars).saturating_sub(1);
    let mut out = String::new();
    let mut rest_used = 0;
    let mut dropped = false;
    for sentence in &sentences {
        if is_key(sentence) {
            out.push_str(sentence);
        } else if rest_used + sentence.chars().count() <= rest_budget {
            rest_used += sentence.chars().count();
            out.push_str(sentence);
        } else {
            dropped = true;
        }
    }
    if dropped {
        out.push('…');
    }
    if out.chars().count() > budget {
        out = format!(
            "{}…",
            out.chars()
                .take(budget.saturating_sub(1))
                .collect::<String>()
        );
    }
    out
}

/// MCP `tools/list` 的结果：`{"tools":[…]}`（顺序 = 规范顺序，逐字节稳定）。
///
/// `in_properties` marks a `properties` map: its keys are property names, not
/// schema keywords, so annotation stripping must not touch them (T-FIX-2021219:
/// the `setTitle` branch lost its `title` property definition this way, leaving
/// `required: ["kind", "title"]` pointing at an undeclared field).
fn compact_input_schema(value: &mut Value, depth: usize, in_properties: bool) {
    /// KEEP 标记原本会无限保留整段说明，曾让 `tools/list` 目录超过
    /// 160 KB 体量判据；保留关键语义的同时给 KEEP 描述设硬上限。
    const KEEP_DESCRIPTION_MAX_CHARS: usize = 140;
    /// `yeban_edit_notes.ops` 的总览说明（逐 kind/批量上限/波纹/示例）
    /// 是 agent 唯一可从 `tools/list` 读到的操作契约，逐字保留。
    const KEEP_FULL_MARKERS: [&str; 1] = ["NoteOp 数组"];
    const KEEP: [&str; 9] = [
        "顶层 `clipId`",
        "整片段",
        "每个",
        "展开",
        "半音",
        "未合并提案随工程容器落盘",
        "dB[-60,24]",
        "Hold 保持起点值",
        "曲线语义",
    ];
    match value {
        Value::Object(map) => {
            if in_properties {
                // Property names, not keywords: recurse into each definition.
            } else if depth >= 4 {
                map.remove("title");
                map.remove("x-envelope");
                if map.get("additionalProperties") == Some(&Value::Bool(false)) {
                    map.remove("additionalProperties");
                }
                let keep_desc =
                    map.get("description")
                        .and_then(Value::as_str)
                        .is_some_and(|text| {
                            text.contains("未合并提案随工程")
                                || text.contains("dB[-60,24]")
                                || text.contains("Hold 保持起点值")
                                || text.contains("曲线语义")
                                // ISS-MYAG7HZP-8E6D66: setParam DeviceParam
                                // addressing contract must survive compaction;
                                // without it the one-of constraints are only
                                // discoverable by trial and error.
                                || text.contains("DeviceParam 寻址")
                        });
                if !keep_desc {
                    map.remove("description");
                }
            } else if let Some(Value::String(text)) = map.get_mut("description") {
                let full = KEEP_FULL_MARKERS.iter().any(|marker| text.contains(marker));
                let keep = KEEP.iter().any(|marker| text.contains(marker));
                let limit = if full {
                    usize::MAX
                } else if keep {
                    KEEP_DESCRIPTION_MAX_CHARS
                } else {
                    32
                };
                if text.chars().count() > limit {
                    *text = format!("{}…", text.chars().take(limit).collect::<String>());
                }
            }
            for (key, child) in map.iter_mut() {
                compact_input_schema(child, depth + 1, !in_properties && key == "properties");
            }
        }
        Value::Array(items) => {
            for item in items {
                compact_input_schema(item, depth + 1, false);
            }
        }
        _ => {}
    }
}

fn compact_output_schema(value: &mut Value, depth: usize, in_properties: bool) {
    match value {
        Value::Object(map) => {
            if in_properties {
                for child in map.values_mut() {
                    compact_output_schema(child, depth + 1, false);
                }
                return;
            }
            map.remove("title");
            let keep_desc = map
                .get("description")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("未合并提案随工程"));
            if !keep_desc {
                map.remove("description");
            }
            if map.get("additionalProperties") == Some(&Value::Bool(false)) {
                map.remove("additionalProperties");
            }
            if depth >= 1 && map.contains_key("type") {
                for key in [
                    "properties",
                    "required",
                    "oneOf",
                    "anyOf",
                    "allOf",
                    "minimum",
                    "maximum",
                ] {
                    map.remove(key);
                }
            }
            for (key, child) in map.iter_mut() {
                compact_output_schema(child, depth + 1, key == "properties");
            }
        }
        Value::Array(items) => {
            for item in items {
                compact_output_schema(item, depth + 1, false);
            }
        }
        _ => {}
    }
}

/// 返回 `tools/list` 缓存清单的只读引用（零整表克隆）。
pub fn catalog_ref() -> &'static Value {
    use std::sync::OnceLock;
    static CACHED: OnceLock<Value> = OnceLock::new();
    CACHED.get_or_init(|| {
        let mut map = Map::new();
        map.insert(
            "tools".to_owned(),
            Value::Array(TOOLS.iter().map(ToolSpec::descriptor).collect()),
        );
        if let Some(Value::Array(tools)) = map.get_mut("tools") {
            for tool in tools {
                if let Some(Value::String(desc)) = tool.get_mut("description")
                    && let Some(stripped) = desc.strip_suffix(TOOL_DESCRIPTION_SUFFIX)
                {
                    *desc = stripped.to_owned();
                }
                if let Some(props) = tool
                    .get_mut("inputSchema")
                    .and_then(|schema| schema.get_mut("properties"))
                    .and_then(Value::as_object_mut)
                {
                    for common in [DRY_RUN_PARAM, IDEMPOTENCY_KEY_PARAM] {
                        if let Some(Value::Object(obj)) = props.get_mut(common) {
                            obj.remove("description");
                        }
                    }
                }
                if let Some(Value::Object(obj)) = tool.get_mut("annotations") {
                    obj.remove("dryRunSupported");
                    obj.remove("idempotent");
                }
                if let Some(schema) = tool.get_mut("inputSchema") {
                    compact_input_schema(schema, 0, false);
                }
                if let Some(schema) = tool.get_mut("outputSchema") {
                    compact_output_schema(schema, 0, false);
                }
            }
        }
        Value::Object(map)
    })
}

fn catalog_name_index() -> &'static std::collections::BTreeMap<&'static str, usize> {
    use std::sync::OnceLock;
    static INDEX: OnceLock<std::collections::BTreeMap<&'static str, usize>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let tools = catalog_ref()["tools"]
            .as_array()
            .expect("catalog_ref().tools 是数组");
        let mut map = std::collections::BTreeMap::new();
        for (idx, tool) in tools.iter().enumerate() {
            if let Some(name) = tool.get("name").and_then(Value::as_str) {
                map.insert(name, idx);
            }
        }
        map
    })
}

/// 返回 `tools/list` 的完整清单（按需缓存）。
pub fn catalog() -> Value {
    catalog_ref().clone()
}

/// [`tools_list`] 的参数校验失败分类（文案与原 String 错误逐字一致）。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ToolsListError {
    /// `params` 不是对象。
    #[error("tools/list 的 params 必须是对象")]
    ParamsNotObject,
    /// `name` 不是字符串。
    #[error("tools/list 的 name 必须是字符串")]
    NameNotString,
    /// `cursor` 不是字符串。
    #[error("tools/list 的 cursor 必须是字符串")]
    CursorNotString,
    /// `pageSize` 不是正整数。
    #[error("tools/list 的 pageSize 必须是正整数")]
    PageSizeNotPositiveInt,
    /// `pageSize` 超出平台整数范围。
    #[error("tools/list 的 pageSize 超出平台整数范围")]
    PageSizeOutOfPlatformRange,
    /// `pageSize` 不在 `1..=TOOL_COUNT`。
    #[error("tools/list 的 pageSize 必须在 1..={count}（实际 {size}）", count = TOOL_COUNT)]
    PageSizeOutOfBounds {
        /// 传入的页大小。
        size: usize,
    },
    /// 不认识的参数名。
    #[error("tools/list 不认识参数 `{other}`（只认 name / cursor / pageSize）")]
    UnknownParam {
        /// 传入的参数名。
        other: String,
    },
    /// `name` 与分页参数同传。
    #[error("tools/list 的 name 与 cursor/pageSize 不可同传：按名拉取时不要给分页参数")]
    NameWithPagination,
    /// 按名拉取的工具名未知。
    #[error("tools/list 未知工具名 `{name}`（共 {count} 个工具）", count = TOOL_COUNT)]
    UnknownToolName {
        /// 传入的工具名。
        name: String,
    },
    /// 分页游标形状非法。
    #[error("tools/list 的 cursor 非法：`{cursor}`（{reason}）")]
    InvalidCursor {
        /// 传入的游标原文。
        cursor: String,
        /// 非法原因。
        reason: &'static str,
    },
    /// 分页游标越界或不在页边界。
    #[error("tools/list 的 cursor 越界或不在页边界：`{cursor}`（共 {count} 个工具，每页 {page_size} 条）", count = TOOL_COUNT)]
    CursorOutOfBounds {
        /// 传入的游标原文。
        cursor: String,
        /// 本次页大小。
        page_size: usize,
    },
}

/// `tools/list` 的缺省全集、显式分页与按名拉取（T-FIX-832 / T-FIX-1738）。
pub fn tools_list(params: Option<&Value>) -> Result<Value, ToolsListError> {
    let mut name: Option<&str> = None;
    let mut cursor: Option<&str> = None;
    let mut page_size: Option<usize> = None;
    if let Some(params) = params {
        let Value::Object(map) = params else {
            return Err(ToolsListError::ParamsNotObject);
        };
        for (key, value) in map {
            match key.as_str() {
                "name" => {
                    let Some(text) = value.as_str() else {
                        return Err(ToolsListError::NameNotString);
                    };
                    name = Some(text);
                }
                "cursor" => {
                    if value.is_null() {
                        continue;
                    }
                    let Some(text) = value.as_str() else {
                        return Err(ToolsListError::CursorNotString);
                    };
                    cursor = Some(text);
                }
                "pageSize" => {
                    if value.is_null() {
                        continue;
                    }
                    let Some(size) = value.as_u64() else {
                        return Err(ToolsListError::PageSizeNotPositiveInt);
                    };
                    let size = usize::try_from(size)
                        .map_err(|_| ToolsListError::PageSizeOutOfPlatformRange)?;
                    if size == 0 || size > TOOL_COUNT {
                        return Err(ToolsListError::PageSizeOutOfBounds { size });
                    }
                    page_size = Some(size);
                }
                // ISS-MXXSB78P：MCP 2024-11-05 的 params._meta（含 progressToken）
                // 是协议保留字段；旧解析把它当未知参数拒 -32602。
                "_meta" => {}
                other => {
                    return Err(ToolsListError::UnknownParam {
                        other: other.to_owned(),
                    });
                }
            }
        }
    }
    if name.is_some() && (cursor.is_some() || page_size.is_some()) {
        return Err(ToolsListError::NameWithPagination);
    }
    let tools = catalog_ref()["tools"]
        .as_array()
        .expect("catalog_ref().tools 是数组");
    if let Some(name) = name {
        let Some(&idx) = catalog_name_index().get(name) else {
            return Err(ToolsListError::UnknownToolName {
                name: name.to_owned(),
            });
        };
        let mut result = Map::new();
        result.insert("tools".to_owned(), Value::Array(vec![tools[idx].clone()]));
        return Ok(Value::Object(result));
    }
    let explicit_page = cursor.is_some() || page_size.is_some();
    let requested_page_size = page_size;
    let default_page_size = page_size.unwrap_or(TOOLS_LIST_PAGE_SIZE);
    let (offset, page_size) = match cursor {
        None => (0, default_page_size),
        Some(text) => parse_tools_list_cursor(text, requested_page_size, default_page_size)?,
    };
    let end = if explicit_page {
        (offset + page_size).min(TOOL_COUNT)
    } else {
        TOOL_COUNT
    };
    let mut result = Map::new();
    result.insert(
        "tools".to_owned(),
        Value::Array(tools[offset..end].to_vec()),
    );
    result.insert("total".to_owned(), Value::from(TOOL_COUNT));
    if end < TOOL_COUNT {
        // 游标自包含偏移与页大小：标准 MCP 跟随方只回传 cursor，不会再带
        // 上一页的 pageSize；只带偏移会让下一页被默认页大小拒绝或改页。
        result.insert(
            "nextCursor".to_owned(),
            Value::from(format!("{TOOLS_LIST_CURSOR_PREFIX}{end}:{page_size}")),
        );
    }
    Ok(Value::Object(result))
}

/// 解析 `tools/list` 的分页游标（T-FIX-832）：只接受服务端发出的 `nextCursor`。
///
/// 现行游标形如 `tools-list:<offset>:<pageSize>`（自包含页大小）；旧式
/// `tools-list:<offset>` 仅在调用方显式给了 pageSize 时按该页大小解释。
fn parse_tools_list_cursor(
    cursor: &str,
    requested_page_size: Option<usize>,
    default_page_size: usize,
) -> Result<(usize, usize), ToolsListError> {
    let Some(rest) = cursor.strip_prefix(TOOLS_LIST_CURSOR_PREFIX) else {
        return Err(ToolsListError::InvalidCursor {
            cursor: cursor.to_owned(),
            reason: "应为服务端发出的 nextCursor",
        });
    };
    let (offset_text, embedded_page_size) = match rest.split_once(':') {
        Some((offset, size)) => {
            let parsed: usize = size.parse().map_err(|_| ToolsListError::InvalidCursor {
                cursor: cursor.to_owned(),
                reason: "页大小必须是十进制整数",
            })?;
            if parsed == 0 || parsed > TOOL_COUNT {
                return Err(ToolsListError::CursorOutOfBounds {
                    cursor: cursor.to_owned(),
                    page_size: parsed,
                });
            }
            (offset, Some(parsed))
        }
        None => (rest, None),
    };
    let offset: usize = offset_text
        .parse()
        .map_err(|_| ToolsListError::InvalidCursor {
            cursor: cursor.to_owned(),
            reason: "偏移必须是十进制整数",
        })?;
    let page_size = match (embedded_page_size, requested_page_size) {
        (Some(embedded), Some(requested)) if embedded != requested => {
            return Err(ToolsListError::InvalidCursor {
                cursor: cursor.to_owned(),
                reason: "pageSize 与游标内嵌的页大小不一致",
            });
        }
        (Some(embedded), _) => embedded,
        (None, Some(requested)) => requested,
        (None, None) => default_page_size,
    };
    if offset >= TOOL_COUNT || !offset.is_multiple_of(page_size) {
        return Err(ToolsListError::CursorOutOfBounds {
            cursor: cursor.to_owned(),
            page_size,
        });
    }
    Ok((offset, page_size))
}

impl ToolSpec {
    /// MCP 工具描述符（`tools/list` 的一项）。
    #[must_use]
    pub fn descriptor(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_owned(), Value::from(self.name));
        let build_note = if self.spec_id == "MCP-TOOL-EXT-MIDI-INPUT" {
            format!("\n\n{}", MIDI_INPUT_BUILD_FEATURE_NOTE)
        } else {
            String::new()
        };
        let budget = TOOL_DESCRIPTION_FINAL_MAX_CHARS
            .saturating_sub(TOOL_DESCRIPTION_SUFFIX.chars().count())
            .saturating_sub(build_note.chars().count());
        let summary = compact_tool_description(self.summary, budget);
        let description = format!("{summary}{build_note}{TOOL_DESCRIPTION_SUFFIX}");
        map.insert("description".to_owned(), Value::from(description));
        map.insert("inputSchema".to_owned(), self.input_schema());
        if let Some(schema) = crate::output_schema::for_tool(self.name) {
            map.insert("outputSchema".to_owned(), schema);
        }
        let mut annotations = Map::new();
        annotations.insert("specId".to_owned(), Value::from(self.spec_id));
        annotations.insert("requiredScope".to_owned(), Value::from(self.scope.as_str()));
        annotations.insert(
            "sideEffect".to_owned(),
            Value::from(self.side_effect.as_str()),
        );
        annotations.insert("dryRunSupported".to_owned(), Value::from(true));
        annotations.insert(
            "sideEffecting".to_owned(),
            Value::from(self.side_effect.is_side_effecting()),
        );
        annotations.insert("idempotent".to_owned(), Value::from(true));
        annotations.insert(
            "errorCodes".to_owned(),
            Value::Array(
                self.errors
                    .iter()
                    .map(|code| Value::from(code.as_str()))
                    .collect(),
            ),
        );
        map.insert("annotations".to_owned(), Value::Object(annotations));
        Value::Object(map)
    }

    /// T-FIX-956：`point` 的嵌套 schema。上界 = `u64::MAX`，与运行时
    #[must_use]
    pub fn automation_point_schema() -> Value {
        serde_json::json!({
            "properties": {
                "tick": {
                    "type": "integer",
                    "minimum": 0_u64,
                    "maximum": u64::MAX,
                },
                "value": {
                    "type": "number",
                    "description": "dB[-60,24]|Pan[-1,1]|Macro[0,1]|CC[0,127]"
                },
                "curve": {
                    "type": "string",
                    "description": "曲线语义: Hold 保持起点值到下一节点（零阶保持）；Step 在起点立即跳到终点值；仅接受上述规范名。",
                    "enum": crate::domain::extension_pure::CURVE_NAMES,
                },
                "pointId": {
                    "type": "string",
                    "description": "可选显式点身份（26 字符 ULID）；与顶层 pointId 同时给必须一致",
                },
            },
            "required": ["tick", "value"],
        })
    }

    /// T-FIX-2020992：`yeban_set_macro` 的 `mappings` 值 schema。items 子
    /// schema 披露 target 六个变体的字段形状与必填项（字段名 snake_case，
    /// 与模型层 `AutomationTarget` 的 serde 载荷逐字一致），agent 仅凭
    /// `tools/list` 即可构造合法 mappings；`null` 与缺省同义（不动映射）。
    #[must_use]
    pub fn macro_mappings_schema() -> Value {
        fn field_schema(field: &str) -> Value {
            match field {
                "track_id" => serde_json::json!({
                    "type": "string",
                    "description": "目标音轨 EntityId (26 字符 ULID)",
                }),
                "edge_id" => serde_json::json!({
                    "type": "string",
                    "description": "发送路由边 EntityId (26 字符 ULID)",
                }),
                "controller" => serde_json::json!({
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 127,
                    "description": "MIDI 控制器号 (0..=127)",
                }),
                "channel" => serde_json::json!({
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 15,
                    "description": "MIDI 通道 (0..=15)，可缺省 (沿用本轨通道)",
                }),
                _ => serde_json::json!({ "type": "integer", "minimum": 0 }),
            }
        }
        // (变体名, 必填字段, 可选字段) —— 与 AutomationTarget 六变体逐一对应。
        const VARIANTS: [(&str, &[&str], &[&str]); 6] = [
            ("TrackVolume", &["track_id"], &[]),
            ("TrackPan", &["track_id"], &[]),
            ("SendGain", &["track_id", "edge_id"], &[]),
            (
                "DeviceParam",
                &["track_id", "slot_index", "param_index"],
                &[],
            ),
            ("Macro", &["track_id", "macro_index"], &[]),
            ("MidiCc", &["track_id", "controller"], &["channel"]),
        ];
        let branches: Vec<Value> = VARIANTS
            .iter()
            .map(|(variant, required, optional)| {
                let mut properties = Map::new();
                for field in required.iter().chain(optional.iter()) {
                    properties.insert((*field).to_owned(), field_schema(field));
                }
                serde_json::json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": [variant],
                    "properties": {
                        (*variant): {
                            "type": "object",
                            "additionalProperties": false,
                            "required": required,
                            "properties": Value::Object(properties),
                        },
                    },
                })
            })
            .collect();
        serde_json::json!({
            "type": ["array", "null"],
            "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["target", "depth"],
                "properties": {
                    "target": {
                        "description": "AutomationTarget 同形载荷: 单键对象，键为变体名，值为该变体的 snake_case 字段对象",
                        "oneOf": branches,
                    },
                    "depth": {
                        "type": "number",
                        "description": "映射振幅 (目标单位)",
                    },
                },
            },
        })
    }

    /// T-FIX-1732：`yeban_open_project` 的 `timeSignature` 值 schema
    #[must_use]
    pub fn time_signature_schema() -> Value {
        serde_json::json!({
            "type": ["string", "object"],
            "anyOf": [
                {
                    "type": "string",
                    "pattern": "^[0-9]+/[0-9]+$",
                    "maxLength": crate::domain::project_create::MAX_TIME_SIGNATURE_TEXT_CHARS,
                    "description": "写侧文本形：\"N/D\"（例 \"3/4\"、\"6/8\"），最长 5 字符（\"32/32\"）；超长解析前拒绝（timeSignatureTooLong）；值域由 TimeSignature::validate 判决",
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["numerator", "denominator"],
                    "properties": {
                        "numerator": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 32,
                            "description": "分子 1..=32",
                        },
                        "denominator": {
                            "type": "integer",
                            "enum": [1, 2, 4, 8, 16, 32],
                            "description": "分母 ∈ {1,2,4,8,16,32}",
                        },
                    },
                    "description": "写侧对象形 = yeban_query_project 的回读形状，可原样写回",
                },
            ],
            "description": "写侧接受 \"N/D\" 文本或 {numerator,denominator} 对象；读侧（yeban_query_project/回执）恒为对象",
        })
    }

    /// T-FIX-956：`ticks` 的 items 约束与条数护栏。上界同 `point.tick`；
    #[must_use]
    pub fn automation_ticks_schema() -> Value {
        serde_json::json!({
            "items": {
                "type": "integer",
                "minimum": 0_u64,
                "maximum": yeban_model::project::MAX_TIMELINE_TICK,
            },
            "maxItems": crate::domain::automation::MAX_READ_TICKS,
        })
    }

    /// 由注册表**派生**的 JSON Schema（`type: object` + `properties` + `required`）。
    #[must_use]
    pub fn input_schema(&self) -> Value {
        let mut properties = Map::new();
        let mut required: Vec<Value> = Vec::new();
        let mut any_of: Vec<Value> = Vec::new();
        for spec in self.all_params() {
            let mut property = properties
                .get(spec.name)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for key in ["minLength", "maxLength"] {
                if let Some(value) = property.get(key).cloned() {
                    property.insert(key.to_owned(), value);
                }
            }
            property.insert("type".to_owned(), json_type_value(spec.json_type));
            property.insert("description".to_owned(), Value::from(spec.doc));
            if let Some(min) = spec.min_len {
                property.insert("minLength".to_owned(), Value::from(min as u64));
            }
            if let Some(max) = spec.max_len {
                property.insert("maxLength".to_owned(), Value::from(max as u64));
            }
            if let Some(items) = spec.items {
                property.insert("items".to_owned(), items());
            }
            if let Some(values) = spec.enum_values {
                property.insert(
                    "enum".to_owned(),
                    Value::Array(values().into_iter().map(Value::from).collect()),
                );
            }
            if let Some(extra) = spec.extra_schema
                && let Value::Object(map) = extra()
            {
                property.extend(map);
            }
            if let Some(default) = spec.default {
                property.insert("default".to_owned(), default.to_value());
            }
            let canonical_property = Value::Object(property);
            properties.insert(spec.name.to_owned(), canonical_property);
            for alias in spec.aliases {
                let mut alias_property = Map::new();
                alias_property.insert("type".to_owned(), json_type_value(spec.json_type));
                alias_property.insert(
                    "description".to_owned(),
                    Value::from(format!("Alias of `{}`.", spec.name)),
                );
                if let Some(default) = spec.default {
                    alias_property.insert("default".to_owned(), default.to_value());
                }
                properties.insert((*alias).to_owned(), Value::Object(alias_property));
            }
            if spec.required {
                if spec.aliases.is_empty() {
                    if !required
                        .iter()
                        .any(|value| value.as_str() == Some(spec.name))
                    {
                        required.push(Value::from(spec.name));
                    }
                } else {
                    for candidate in std::iter::once(spec.name).chain(spec.aliases.iter().copied())
                    {
                        let mut branch = Map::new();
                        branch.insert(
                            "required".to_owned(),
                            Value::Array(vec![Value::from(candidate)]),
                        );
                        any_of.push(Value::Object(branch));
                    }
                }
            }
        }
        let mut schema = Map::new();
        schema.insert("type".to_owned(), Value::from("object"));
        schema.insert("properties".to_owned(), Value::Object(properties));
        if !required.is_empty() {
            schema.insert("required".to_owned(), Value::Array(required));
        }
        if !any_of.is_empty() {
            schema.insert("anyOf".to_owned(), Value::Array(any_of));
        }
        schema.insert("additionalProperties".to_owned(), Value::from(false));
        Value::Object(schema)
    }

    /// 把兼容别名规范成规范名。
    fn normalize_aliases(&self, arguments: &mut Map<String, Value>) -> Result<(), ToolCallError> {
        for spec in self.all_params() {
            for alias in spec.aliases {
                let Some(alias_value) = arguments.remove(*alias) else {
                    continue;
                };
                if let Some(canonical) = arguments.get(spec.name) {
                    if canonical != &alias_value {
                        return Err(ToolCallError::ConflictingParamAlias {
                            name: spec.name.to_owned(),
                            alias: (*alias).to_owned(),
                        });
                    }
                } else {
                    arguments.insert(spec.name.to_owned(), alias_value);
                }
            }
        }
        Ok(())
    }
}

/// `tools/call` 解析 / 校验失败的形状。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ToolCallError {
    /// `params` 不是对象。
    #[error("`params` 必须是对象, 形如 {{\"name\": \"yeban_*\", \"arguments\": {{...}}}}")]
    ParamsNotAnObject,
    /// 缺少 `name`。
    #[error("缺少字符串字段 `name`")]
    MissingName,
    /// `arguments` 缺失（契约 `definitions.ToolCall` 把它列为 required）。
    #[error("缺少对象字段 `arguments` (契约 ToolCall 的必填项)")]
    MissingArguments,
    /// `arguments` 不是对象。
    #[error("`arguments` 必须是 JSON 对象")]
    ArgumentsNotAnObject,
    /// 工具名不在契约枚举里。
    #[error("工具 `{name}` 不在契约工具集中")]
    UnknownTool {
        /// 传入的工具名。
        name: String,
    },
    /// 缺少必填参数。
    #[error("缺少必填参数 `{name}`")]
    MissingParam {
        /// 参数名。
        name: String,
    },
    /// 参数类型不对。
    #[error("参数 `{name}` 类型非法, 期望 `{expected}`")]
    InvalidParam {
        /// 参数名。
        name: String,
        /// 期望的 JSON 类型。
        expected: &'static str,
    },
    /// 字符串参数**长度越界**（`minLength` / `maxLength`，Unicode 码点计数）。
    #[error("参数 `{name}` 长度越界 (minLength = {min:?}, maxLength = {max:?})")]
    ParamLengthOutOfRange {
        /// 参数名。
        name: String,
        /// 契约声明的下界。
        min: Option<usize>,
        /// 契约声明的上界。
        max: Option<usize>,
    },
    /// 字符串参数**纯空白**（当前仅 `idempotencyKey`，T-FIX-2020981）。
    #[error(
        "参数 `{name}` 不得为空或纯空白（空键会静默禁用去重、纯空白键会作字面共享键）；给一个含非空白字符的键，或省略该参数"
    )]
    BlankParam {
        /// 参数名。
        name: String,
    },
    /// 兼容别名与规范名同给且值不同。
    #[error(
        "参数 `{alias}` 与规范名 `{name}` 同时出现且值不同；只给一个（`{alias}` 是 `{name}` 的别名）"
    )]
    ConflictingParamAlias {
        /// 规范名。
        name: String,
        /// 别名。
        alias: String,
    },
    /// 未知参数。
    #[error("未知参数 `{name}`")]
    UnknownParam {
        /// 参数名。
        name: String,
    },
}

/// 一次已解析并校验过的工具调用。
#[derive(Clone, Debug)]
pub struct ToolCall {
    /// 命中的工具规范。
    pub tool: &'static ToolSpec,
    /// 实参。
    pub arguments: Map<String, Value>,
}

impl ToolCall {
    /// 由 `tools/call` 的 `params` 解析并**校验**。
    pub fn from_params(params: Option<&Value>) -> Result<Self, ToolCallError> {
        let Some(Value::Object(object)) = params else {
            return Err(ToolCallError::ParamsNotAnObject);
        };
        let name = match object.get("name") {
            Some(Value::String(name)) => name.as_str(),
            _ => return Err(ToolCallError::MissingName),
        };
        // ISS-MXXSB81E：MCP 2024-11-05 允许 tools/call 省略 arguments（= 空对象）；
        // 契约旧版把它列为必填并拒 -32602，与无参工具（query/list）的标准调用冲突。
        let mut arguments = match object.get("arguments") {
            Some(Value::Object(arguments)) => arguments.clone(),
            Some(_) => return Err(ToolCallError::ArgumentsNotAnObject),
            None => Map::new(),
        };
        // Transparently resolve `yeban_`-prefixed aliases for the 7 canonical non-prefixed tools
        // while keeping TOOL_COUNT == 62 unchanged.
        let resolved_tool = tool(name).or_else(|| {
            name.strip_prefix("yeban_").and_then(|bare| {
                matches!(
                    bare,
                    "get_song_overview"
                        | "compare_song_snapshots"
                        | "synthesize_singing"
                        | "svs_job"
                        | "slice_audio"
                        | "polish_vocal"
                        | "audio_to_midi"
                )
                .then(|| tool(bare))
                .flatten()
            })
        });
        let Some(tool) = resolved_tool else {
            return Err(ToolCallError::UnknownTool {
                name: name.to_owned(),
            });
        };
        tool.normalize_aliases(&mut arguments)?;
        tool.validate_arguments(&arguments)?;
        Ok(Self { tool, arguments })
    }

    /// `dryRun` 是否为真。
    #[must_use]
    pub fn is_dry_run(&self) -> bool {
        self.arguments
            .get(DRY_RUN_PARAM)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// 幂等键。空串与纯空白在参数校验层已被响亮拒绝（T-FIX-2020680 /
    /// T-FIX-2020981），这里的过滤只是防御性兜底，不得再被当作语义。
    #[must_use]
    pub fn idempotency_key(&self) -> Option<&str> {
        self.arguments
            .get(IDEMPOTENCY_KEY_PARAM)
            .and_then(Value::as_str)
            .filter(|key| !key.trim().is_empty())
    }

    /// 去掉公共参数后的领域实参（`dryRun` / `idempotencyKey` 不属于领域语义）。
    #[must_use]
    pub fn domain_arguments(&self) -> Map<String, Value> {
        let mut map = self.arguments.clone();
        map.remove(DRY_RUN_PARAM);
        map.remove(IDEMPOTENCY_KEY_PARAM);
        map
    }
}

/// 工具调用的结果，形状对齐 `schemas/mcp-tools.schema.json` 的 `definitions.ToolResponse`。
#[derive(Clone, Debug, PartialEq)]
pub enum ToolResponse {
    /// `{"status":"success","data":{...}}`
    Success {
        /// 领域数据（**必须是对象**，契约要求 `data` 是 object）。
        data: Value,
    },
    /// `{"status":"error","error":{"code":...,"message":...}}`
    Failure {
        /// 领域错误码。
        code: ErrorCode,
        /// 人话信息。
        message: String,
        /// 结构化补充。
        data: Option<Value>,
    },
}

impl ToolResponse {
    /// 成功。
    #[must_use]
    pub fn success(data: Value) -> Self {
        Self::Success { data }
    }

    /// 往成功回执的 `data` 里写入 [`COMMIT_MODEL_KEY`]（`ADR-0032` **D2** 的唯一注入点）。
    #[must_use]
    pub fn with_commit_model(self, model: &'static str) -> Self {
        match self {
            Self::Success { data } => {
                let mut data = data;
                if let Some(object) = data.as_object_mut() {
                    object.insert(COMMIT_MODEL_KEY.to_owned(), Value::from(model));
                }
                Self::Success { data }
            }
            failure @ Self::Failure { .. } => failure,
        }
    }

    /// 失败。
    #[must_use]
    pub fn failure(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Failure {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// `status` 字段值。
    #[must_use]
    pub const fn status(&self) -> &'static str {
        match self {
            Self::Success { .. } => "success",
            Self::Failure { .. } => "error",
        }
    }

    /// 错误码（成功时为 `None`）。
    #[must_use]
    pub const fn error_code(&self) -> Option<ErrorCode> {
        match self {
            Self::Success { .. } => None,
            Self::Failure { code, .. } => Some(*code),
        }
    }

    /// 契约形状的 JSON 值。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("status".to_owned(), Value::from(self.status()));
        match self {
            Self::Success { data } => {
                map.insert("data".to_owned(), data.clone());
            }
            Self::Failure {
                code,
                message,
                data,
            } => {
                let mut error = Map::new();
                error.insert("code".to_owned(), Value::from(code.as_str()));
                error.insert("message".to_owned(), Value::from(message.clone()));
                if let Some(data) = data {
                    error.insert("data".to_owned(), data.clone());
                }
                map.insert("error".to_owned(), Value::Object(error));
            }
        }
        Value::Object(map)
    }
}

#[cfg(test)]
mod tests {
    use super::{ErrorCode, TOOLS, tools_declaring};

    /// T-FIX-2016924（ISS-MXJV8OHK-FABF07）：全部工具最终 description
    /// （含固定后缀与 build note）不得超过 1024 字符——常见 MCP 客户端
    /// 的 tool description 上限。红对照：修前 `yeban_edit_notes` 因
    /// KEEP 白名单跳过截断，实测约 1451 字符，本断言失败。
    #[test]
    fn final_descriptions_within_1024_chars_2016924() {
        let mut offenders = Vec::new();
        for spec in &TOOLS {
            let descriptor = spec.descriptor();
            let description = descriptor["description"]
                .as_str()
                .expect("descriptor description is a string");
            let chars = description.chars().count();
            if chars > 1024 {
                offenders.push(format!("{}: {chars} chars", spec.name));
            }
        }
        assert!(
            offenders.is_empty(),
            "final descriptions over 1024 chars: {offenders:?}"
        );
    }

    /// T-FIX-2019663（审计 R1692-3 F2）：SVS 两工具描述里手抄的缺省服务
    /// 地址必须与 `domain::svs::DEFAULT_SERVICE_URL` 一致——注册表是
    /// `&'static str` 常量表，`concat!` 无法插值常量，故以判据守卫：
    /// 只改常量不改描述（或反之）即红。docs/mcp 由
    /// `scripts/docs/mcp_tool_docs.py` 从本注册表生成，随描述同步。
    #[test]
    fn svs_descriptions_carry_default_service_url_2019663() {
        let default_url = crate::domain::svs::DEFAULT_SERVICE_URL;
        let submit = TOOLS
            .iter()
            .find(|spec| spec.name == "synthesize_singing")
            .expect("synthesize_singing registered");
        assert!(
            submit.summary.contains(default_url),
            "synthesize_singing summary must carry {default_url}: {}",
            submit.summary
        );
        for name in ["synthesize_singing", "svs_job"] {
            let spec = TOOLS
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("{name} registered"));
            let param = spec
                .params
                .iter()
                .find(|param| param.name == "service_url")
                .unwrap_or_else(|| panic!("{name} declares service_url"));
            assert!(
                param.doc.contains(default_url),
                "{name} service_url doc must carry {default_url}: {}",
                param.doc
            );
        }
    }

    /// T-FIX-2016924：截断不得丢掉 `yeban_edit_notes` 的关键契约句
    /// （KEEP 白名单的本意），且最终 description 仍在上限内。
    #[test]
    fn edit_notes_description_keeps_contract_sentence_2016924() {
        let spec = TOOLS
            .iter()
            .find(|spec| spec.name == "yeban_edit_notes")
            .expect("yeban_edit_notes registered");
        let descriptor = spec.descriptor();
        let description = descriptor["description"]
            .as_str()
            .expect("descriptor description is a string");
        assert!(
            description
                .contains("本调用永远写入隔离提案分支，必须 `yeban_merge_proposal` 才落到 main"),
            "key contract sentence must survive compaction: {description}"
        );
        assert!(
            description.chars().count() <= 1024,
            "edit_notes final description {} chars over 1024",
            description.chars().count()
        );
    }

    /// T-FIX-2020312：`yeban_edit_notes.ops` 描述须披露传输层 1 MiB
    /// 单请求上限与安全分块条数（修前 schema 无任何披露，超限才知）。
    #[test]
    fn edit_notes_ops_doc_discloses_request_cap_2020312() {
        let spec = TOOLS
            .iter()
            .find(|spec| spec.name == "yeban_edit_notes")
            .expect("yeban_edit_notes registered");
        let ops = spec
            .params
            .iter()
            .find(|param| param.name == "ops")
            .expect("ops param registered");
        for needle in ["1048576", "1 MiB", "4096", "512KiB", "无部分施加"] {
            assert!(
                ops.doc.contains(needle),
                "ops doc must disclose {needle}: {}",
                ops.doc
            );
        }
        // 披露值须与传输层常量一致，不得手抄漂移。
        assert_eq!(crate::transport::stdio::MAX_LINE_BYTES, 1_048_576);
        assert_eq!(crate::transport::stdio::SUGGESTED_MAX_OPS_PER_CHUNK, 4096);
    }

    /// T-FIX-2016915：`yeban_list_proposals.kind` 说明里逐字列出的合法值
    /// 必须与 `PROPOSAL_KINDS` 全集一致（修前漏 `freeze`，只列八类）。
    #[test]
    fn list_proposals_kind_doc_lists_all_kinds_2016915() {
        let spec = TOOLS
            .iter()
            .find(|spec| spec.name == "yeban_list_proposals")
            .expect("yeban_list_proposals registered");
        let kind = spec
            .params
            .iter()
            .find(|param| param.name == "kind")
            .expect("kind param registered");
        let all = crate::domain::proposal::PROPOSAL_KINDS.join(" / ");
        assert!(
            kind.doc.contains(&all),
            "kind doc must list every PROPOSAL_KINDS value ({all}): {}",
            kind.doc
        );
    }

    /// T-FIX-2014520：打开容器时路由成环运行期回 `ROUTING_CYCLE_DETECTED`
    /// （domain/store.rs container_fault），声明表必须同步列出。
    #[test]
    fn open_project_declares_routing_cycle_detected() {
        assert!(tools_declaring(ErrorCode::RoutingCycleDetected).contains(&"yeban_open_project"));
    }

    /// T-FIX-2016263（裁决 3315）：F-01 至 F-04 的 errors 注册须与可达错误码一致。
    /// 红对照：修前以下断言失败（注册缺失），修后通过。
    #[test]
    fn errors_registry_matches_reachable_codes_2016263() {
        // F-01：query_project：limit/offset 越界 → InvalidParameterRange（view::parse），
        // 无活跃工程 → NoActiveProject（plan_query 的 require_active）。
        assert!(
            tools_declaring(ErrorCode::InvalidParameterRange).contains(&"yeban_query_project"),
            "F-01: query_project must declare InvalidParameterRange"
        );
        assert!(
            tools_declaring(ErrorCode::NoActiveProject).contains(&"yeban_query_project"),
            "F-01: query_project must declare NoActiveProject"
        );
        // F-02：undo/redo：steps 越界 / BatchTooLarge → InvalidParameterRange，
        // 分支冲突 → Conflict（undo_refusal_to_fault）。
        for name in ["yeban_undo", "yeban_redo"] {
            assert!(
                tools_declaring(ErrorCode::InvalidParameterRange).contains(&name),
                "F-02: {name} must declare InvalidParameterRange"
            );
            assert!(
                tools_declaring(ErrorCode::Conflict).contains(&name),
                "F-02: {name} must declare Conflict"
            );
        }
        // F-03：apply_preset：trackIndex 越界 → IndexOutOfBounds（resolve_track_by_index）。
        assert!(
            tools_declaring(ErrorCode::IndexOutOfBounds).contains(&"yeban_apply_preset"),
            "F-03: apply_preset must declare IndexOutOfBounds"
        );
        // F-04：close_project：保存路径落盘失败 → IoError，磁盘写满 → DiskFull（apply_save）。
        assert!(
            tools_declaring(ErrorCode::IoError).contains(&"yeban_close_project"),
            "F-04: close_project must declare IoError"
        );
        assert!(
            tools_declaring(ErrorCode::DiskFull).contains(&"yeban_close_project"),
            "F-04: close_project must declare DiskFull"
        );
    }
}

#[cfg(test)]
mod tools_list_error_tests {
    use serde_json::json;

    use super::{TOOL_COUNT, ToolsListError, tools_list};

    #[test]
    fn tools_list_error_text_is_pinned() {
        let cases = [
            (json!([]), "tools/list 的 params 必须是对象"),
            (json!({"name": 1}), "tools/list 的 name 必须是字符串"),
            (json!({"cursor": 1}), "tools/list 的 cursor 必须是字符串"),
            (
                json!({"pageSize": "x"}),
                "tools/list 的 pageSize 必须是正整数",
            ),
            (
                json!({"pageSize": 0}),
                &format!("tools/list 的 pageSize 必须在 1..={TOOL_COUNT}（实际 0）"),
            ),
            (
                json!({"bogus": 1}),
                "tools/list 不认识参数 `bogus`（只认 name / cursor / pageSize）",
            ),
            (
                json!({"name": "yeban_query", "cursor": "x"}),
                "tools/list 的 name 与 cursor/pageSize 不可同传：按名拉取时不要给分页参数",
            ),
            (
                json!({"name": "nope"}),
                &format!("tools/list 未知工具名 `nope`（共 {TOOL_COUNT} 个工具）"),
            ),
            (
                json!({"cursor": "bogus"}),
                "tools/list 的 cursor 非法：`bogus`（应为服务端发出的 nextCursor）",
            ),
        ];
        for (params, expected) in cases {
            let error = tools_list(Some(&params)).unwrap_err();
            assert_eq!(error.to_string(), expected);
        }
        assert!(matches!(
            tools_list(Some(&json!([]))).unwrap_err(),
            ToolsListError::ParamsNotObject
        ));
    }
}
