//! 成功响应的 **`data` 形状**（`tools/list` 的 `outputSchema`）[#176，`#174` 坑⑥]。

use serde_json::{Map, Value, json};

/// 这些 schema 校验的层级（`ToolResponse` 信封里的 `data`）。
pub const VALIDATES: &str = "result.data";

/// 已经声明 `outputSchema` 的主力工具（`#176` 的五工具面 ＋ 提案类三工具 ＋
pub const COVERED_TOOLS: [&str; 16] = [
    "yeban_propose_section",
    "yeban_edit_notes",
    "yeban_set_macro",
    "yeban_render_master",
    "yeban_merge_proposal",
    "yeban_reject_proposal",
    "yeban_undo",
    "yeban_redo",
    "yeban_edit_automation",
    "yeban_query_engine_state",
    "yeban_open_project",
    "yeban_save_project",
    "yeban_close_project",
    "yeban_query_project",
    "yeban_list_proposals",
    "yeban_freeze_track",
];

/// 按工具名取成功响应的 `data` schema；未声明时为 `None`。
#[must_use]
pub fn for_tool(name: &str) -> Option<Value> {
    static CACHE: std::sync::OnceLock<std::collections::BTreeMap<&'static str, Value>> =
        std::sync::OnceLock::new();
    let table = CACHE.get_or_init(|| {
        std::collections::BTreeMap::from([
            ("yeban_propose_section", propose_section()),
            ("yeban_edit_notes", edit_notes()),
            ("yeban_set_macro", set_macro()),
            ("yeban_render_master", render_master()),
            ("yeban_merge_proposal", merge_proposal()),
            ("yeban_reject_proposal", reject_proposal()),
            ("yeban_undo", undo()),
            ("yeban_redo", redo()),
            ("yeban_edit_automation", edit_automation()),
            ("yeban_query_engine_state", query_engine_state()),
            ("yeban_open_project", open_project()),
            ("yeban_save_project", save_project()),
            ("yeban_close_project", close_project()),
            ("yeban_query_project", query_project()),
            ("yeban_list_proposals", list_proposals()),
            ("yeban_freeze_track", freeze_track()),
        ])
    });
    table.get(name).cloned()
}

/// 校验失败的一处读数（**路径 + 原因**，不是布尔）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// 出问题的 JSON 路径（`$` 开头；数组下标写成 `$.warnings[0].code`，s29 起递归会带下标）。
    pub path: String,
    /// 人话原因（逐字进判据输出）。
    pub message: String,
}

impl Violation {
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Violation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.path, self.message)
    }
}

/// 用一份 schema 校验一份 `data`：顶层必须是对象，且逐层核对 `type` / `const` / `enum` / `required` / `properties` / `items`。
pub fn validate(schema: &Value, data: &Value) -> Result<(), Violation> {
    check_declared(schema, data, "$")?;
    let object = match data.as_object() {
        Some(object) => object,
        None => {
            return Err(Violation::new(
                "$",
                format!("顶层必须是对象, 实际是 {}", json_type_name(data)),
            ));
        }
    };
    check_object_fields(schema, object, "$")?;
    Ok(())
}

/// 已声明字段的逐层核对：`required` 的缺席 ＋ `properties` 的递归 ＋ 数组的 `items` 递归。
fn check_object_fields(
    schema: &Value,
    object: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<(), Violation> {
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required {
            let name = name.as_str().unwrap_or_default();
            if !object.contains_key(name) {
                return Err(Violation::new(
                    format!("{path}.{name}"),
                    "`required` 声明了这个字段, 但响应里没有",
                ));
            }
        }
    }
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            if let Some(value) = object.get(name) {
                check_declared_field(property, value, &format!("{path}.{name}"))?;
            }
        }
    }
    Ok(())
}

/// 一处已声明字段对一份取值的递归核对：先 [`check_declared`]（类型 / `const` / `enum`），
fn check_declared_field(schema: &Value, value: &Value, path: &str) -> Result<(), Violation> {
    check_declared(schema, value, path)?;
    if let Some(object) = value.as_object() {
        check_object_fields(schema, object, path)?;
    } else if let Some(elements) = value.as_array()
        && let Some(items) = schema.get("items")
    {
        for (index, element) in elements.iter().enumerate() {
            check_declared_field(items, element, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

/// [`validate`] ＋ "**声明的每个字段名都出现**"（用于反校一份"全字段"的真实响应）。
pub fn validate_complete(schema: &Value, data: &Value) -> Result<(), Violation> {
    validate(schema, data)?;
    let object = data.as_object().ok_or_else(|| {
        Violation::new(
            "$",
            format!("顶层必须是对象, 实际是 {}", json_type_name(data)),
        )
    })?;
    for name in declared_fields(schema) {
        if !object.contains_key(&name) {
            return Err(Violation::new(
                format!("$.{name}"),
                "schema 声明了这个字段, 但这份真实响应里没有",
            ));
        }
    }
    Ok(())
}

/// schema 顶层 `properties` 的键（升序 = 与对象序列化顺序无关的确定性读数）。
#[must_use]
pub fn declared_fields(schema: &Value) -> Vec<String> {
    let mut names: Vec<String> = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|properties| properties.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// 一处声明对一份取值的核对：`type` ＋ `const` ＋ `enum`。
fn check_declared(schema: &Value, value: &Value, path: &str) -> Result<(), Violation> {
    if let Some(kind) = schema.get("type") {
        let matches = match kind {
            Value::String(kind) => json_type_matches(kind, value),
            Value::Array(kinds) => kinds
                .iter()
                .filter_map(Value::as_str)
                .any(|kind| json_type_matches(kind, value)),
            _ => true,
        };
        if !matches {
            return Err(Violation::new(
                path,
                format!(
                    "schema 声明 type = {kind}, 实际是 {}",
                    json_type_name(value)
                ),
            ));
        }
    }
    if let Some(constant) = schema.get("const")
        && constant != value
    {
        return Err(Violation::new(
            path,
            format!("schema 声明 const = {constant}, 实际是 {value}"),
        ));
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.iter().any(|candidate| candidate == value)
    {
        return Err(Violation::new(
            path,
            format!("schema 声明 enum = {allowed:?}, 实际是 {value}"),
        ));
    }
    Ok(())
}

fn json_type_matches(kind: &str, value: &Value) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// 一份 schema 的公共外壳（`type: object` ＋ 校验层级标记）。
fn envelope(title: &str, description: &str) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert(
        "$schema".to_owned(),
        Value::from("https://json-schema.org/draft/2020-12/schema"),
    );
    map.insert("title".to_owned(), Value::from(title));
    map.insert("description".to_owned(), Value::from(description));
    map.insert("x-yeban-validates".to_owned(), Value::from(VALIDATES));
    map.insert("type".to_owned(), Value::from("object"));
    map
}

fn finish(mut map: Map<String, Value>, required: &[&str], properties: Value) -> Value {
    map.insert(
        "required".to_owned(),
        Value::Array(required.iter().map(|name| Value::from(*name)).collect()),
    );
    map.insert("properties".to_owned(), properties);
    Value::Object(map)
}

/// `commitModel` 的声明（`ADR-0032` **D1/D3**）。
fn commit_model_schema() -> Value {
    json!({
        "type": "string",
        "enum": crate::domain::COMMIT_MODEL_VALUES.to_vec(),
        "description": "提交模型：`proposal`=未落盘需 merge；`proposalAutoMerged`=已合并；`direct`=已生效；`none`=本次无提交。"
    })
}

/// 给一份 schema 补上 `commitModel`（`required` 与 `properties` **一起**补）。
fn with_commit_model(mut schema: Value) -> Value {
    if let Value::Object(map) = &mut schema {
        if let Some(Value::Array(required)) = map.get_mut("required") {
            required.push(Value::from(crate::tools::COMMIT_MODEL_KEY));
        }
        if let Some(Value::Object(properties)) = map.get_mut("properties") {
            properties.insert(
                crate::tools::COMMIT_MODEL_KEY.to_owned(),
                commit_model_schema(),
            );
        }
    }
    schema
}

/// `removedEdges` 条目形状（T-FIX-2020975）：disconnectRouting 删边回执
/// 逐边点名，提案摘要与 edit_notes 顶层共用同一声明。
fn removed_edge_items() -> Value {
    json!({
        "type": "object",
        "required": ["edgeId", "edgeKind", "sourceNode", "destinationNode", "gainDb"],
        "properties": {
            "edgeId": {"type": "string"},
            "edgeKind": {"type": "string"},
            "sourceNode": {"type": "string"},
            "destinationNode": {"type": "string"},
            "gainDb": {"type": ["number", "null"]}
        },
        "additionalProperties": false
    })
}

/// 提案记录的**摘要**形状（[`crate::domain::proposal::Proposal::summary`]）。
fn proposal_summary_schema() -> Value {
    json!({
        "type": "object",
        "required": [
            "proposalId", "branch", "kind", "title", "description", "status", "baseCommit",
            "headCommit", "mergeCommit", "createdAt", "createdSeq", "resolvedAt", "resolution",
            "opCount",
            "opKinds"
        ],
        "properties": {
            "proposalId": {"type": "string"},
            "branch": {"type": "string"},
            "kind": {"type": "string"},
            "title": {"type": "string"},
            "description": {"type": "string"},
            "status": {"type": "string"},
            "baseCommit": {"type": "string"},
            "headCommit": {"type": "string"},
            "mergeCommit": {"type": ["string", "null"]},
            "createdAt": {"type": "integer"},
            "createdSeq": {"type": "integer"},
            "resolvedAt": {"type": ["integer", "null"]},
            "resolution": {"type": ["string", "null"]},
            "opCount": {"type": "integer"},
            "opKinds": {"type": "array", "items": {"type": "string"}},
            "opSummary": {"type": "array", "description": "逐 op 审阅摘要；SetParam 条目带 track_id/lane/oldValue/newValue/clamped（钳位时另带 requestedValue/appliedValue），DeviceParam 另带 deviceId/paramName/slotIndex/paramIndex（旧存档提案无捕获时为 null 明示未知），merge 前可审阅", "items": {"type": "object"}},
            "opSummaryTruncated": {"type": "boolean"},
            "placementResults": {
                "type": "array",
                "description": "批量 placementIds move/remove 逐项结果（至多 8 条，placementResultCount 为总数，placementResultsTruncated 标截断）：placementId/success/action 与受影响 cue（cueNumber/cueName）、重叠冲突（overlaps[].otherPlacementId）身份；structuredContent 同步带此字段",
                "items": {"type": "object"}
            },
            "placementResultCount": {"type": "integer", "minimum": 0},
            "placementResultsTruncated": {"type": "boolean"},
            "removedEdges": {"type": "array", "items": removed_edge_items()},
            "disconnectedRoutingEdgeCount": {"type": "integer", "minimum": 0},
            "removedEdgesTruncated": {"type": "boolean"}
        }
    })
}

/// 提案记录的**完整**形状（摘要 ＋ 逐条 op；`yeban_merge_proposal` 的 `proposal`）。
fn proposal_detail_schema() -> Value {
    let mut schema = proposal_summary_schema();
    if let Value::Object(map) = &mut schema
        && let Some(Value::Object(properties)) = map.get_mut("properties")
    {
        properties.insert(
            "ops".to_owned(),
            json!({"type": "array", "items": {"type": "object"}}),
        );
    }
    schema
}

/// 撤销 / 重做响应里的模型读数（[`crate::domain::undo_display_value`]）。
fn undo_display_schema() -> Value {
    json!({
        "type": "object",
        "required": [
            "branch", "branchPresent", "head", "commitCount", "branchCount",
            "undone", "undoable", "canUndo", "canRedo"
        ],
        "properties": {
            "branch": {"type": ["string", "null"]},
            "branchPresent": {"type": "boolean"},
            "head": {"type": ["string", "null"]},
            "commitCount": {"type": "integer"},
            "branchCount": {"type": "integer"},
            "undone": {"type": "integer"},
            "undoable": {"type": "integer"},
            "canUndo": {"type": "boolean"},
            "canRedo": {"type": "boolean"},
            "historyOps": {"type": "integer"},
            "historyEstimatedBytes": {"type": "integer"},
            "historyMaxCommits": {"type": "integer"},
            "historyPrunedTotal": {"type": "integer"}
        }
    })
}

/// `data.warnings[].code` 的**逐工具子集**（提案族三个广播工具）。全名册的唯一权威是
const PROPOSAL_WARNING_CODES: [&str; 26] = [
    "containmentOverlapNoCrossfade",
    "deviceOnSilentTrack",
    "duplicateOperationTarget",
    "editOnInaudibleTrack",
    "effectParamShadowed",
    "frozenTrackMixEdit",
    "internalEffectNoArmingParams",
    "internalInstrumentOnNonMidiTrack",
    "mutedSidechainKey",
    "orphanClipCreated",
    "placementCueMoved",
    "placementCueOverwritten",
    "placementCueRemoved",
    "pitchExceedsNyquist",
    "removedOnlyInstrument",
    "sameNameClipExists",
    "sameNameScene",
    "sameNameSection",
    "setParamOnBypassedDevice",
    "sidechainEdgeCascadeRemoved",
    "sidechainMissingKeyConsumer",
    "trackIdOverride",
    "unrecognisedEffectParam",
    "unrecognisedInstrumentParam",
    "zeroVelocityNote",
    "zeroVelocityRevived",
];

/// `data.warnings[].code` 的逐工具子集（母带）。七条来源 `clipping_warning` +
/// ⭐ ADR 4148：`sidechainEdgeSkipped` —— 被渲染跳过的侧链边逐条点名（含原因线名）。
const RENDER_WARNING_CODES: [&str; 31] = [
    "dcOffsetDetected",
    "drumNotesUnmapped",
    "exportClipping",
    "exportEndMarkerNotFound",
    "exportEndTruncated",
    "exportTruePeak",
    "frozenBakeFailed",
    "incompleteDrumNoteMap",
    "irFallbackSynthesized",
    "masterAlignmentNotConverged",
    "masterBusMuted",
    "masterBusSoloIgnored",
    "masterFaderAboveUnity",
    "monoStereoMetricsPreDownmix",
    "missingAudioAssets",
    "mutedSidechainKey",
    "normalizeSilentMaster",
    "normalizeTruePeakUnverified",
    "orphanTempFile",
    "parameterClamped",
    "pitchExceedsNyquist",
    "pluginsNotExecuted",
    "schemaValidationFailed",
    "sidechainEdgeSkipped",
    "sidechainMissingKeyConsumer",
    "silentSources",
    "silentTailPadding",
    "soloStateActive",
    "stereoPhaseCancellation",
    "threadsClamped",
    "unroutedTracks",
];

/// 提案族 `warnings[]` 的**逐条形状** —— 三个工具共用一份，因为它们的读数来自同一拼装点
#[must_use]
fn proposal_warning_items() -> Value {
    json!({
        "type": "object",
        "required": ["code", "hint"],
        "properties": {
            "code": {"type": "string", "enum": PROPOSAL_WARNING_CODES.to_vec()},
            "clipName": {"type": "string"},
            "clipId": {"type": "string"},
            "sameNameClipIds": {"type": "array", "items": {"type": "string"}},
            "deviceName": {"type": "string"},
            "trackKind": {"type": "string"},
            "paramName": {"type": "string"},
            "knownParams": {"type": "array", "items": {"type": "string"}},
            "trackId": {"type": "string"},
            "track": {"type": "string"},
            "deviceId": {"type": "string"},
            "edgeId": {"type": "string"},
            "edgeKind": {"type": "string"},
            "sourceNode": {"type": "string"},
            "destinationNode": {"type": "string"},
            "destinationName": {"type": "string"},
            "destinationTrackId": {"type": "string"},
            "gainDb": {"type": "number"},
            "consumerConnected": {"type": "boolean"},
            "reason": {"type": "string"},
            "removedTrackId": {"type": "string"},
            "placements": {"type": "integer"},
            "soundingPlacements": {"type": "integer"},
            "notes": {"type": "integer"},
            "triggeringNotes": {"type": "integer"},
            "severity": {"type": "string"},
            "blocking": {"type": "boolean"},
            "count": {"type": "integer"},
            "sidechainCount": {"type": "integer"},
            "destinations": {"type": "array", "items": {"type": "object"}},
            "surface": {"type": "string"},
            "pitchShiftCents": {"type": "number"},
            "pitchRatio": {"type": "number"},
            "cutoffHz": {"type": "number"},
            "attenuatedEnergyFraction": {"type": "number"},
            "examples": {"type": "array", "items": {"type": "object"}},
            "devices": {"type": "array", "items": {"type": "object"}},
            "hint": {"type": "string"},
            "firstOpIndex": {"type": "integer"},
            "opIndex": {"type": "integer"},
            "lane": {"type": "string"},
            "clamped": {"type": "boolean"},
            "clampedCount": {"type": "integer"},
            "truncated": {"type": "boolean"},
            "slotIndex": {"type": "integer"},
            "paramIndex": {"type": "integer"},
            "previousValue": {"type": "number"},
            "requestedValue": {"type": "number"},
            "appliedValue": {"type": "number"},
            "delta": {"type": "number"},
            "message": {"type": "string"},
            "target": {"type": "string"},
            "kind": {"type": "string"},
            "duplicateCount": {"type": "integer"}
        }
    })
}

/// 缺样本条目的形状（T-FIX-48 后续）：保存侧 `missingSamples.items[]` 与提案侧
#[must_use]
fn missing_sample_items() -> Value {
    json!({
        "type": "object",
        "required": ["trackId", "binding", "sample", "reason", "detail"],
        "properties": {
            "trackId": {"type": "string"},
            "binding": {"type": "string"},
            "sample": {"type": ["string", "null"]},
            "reason": {"type": "string"},
            "detail": {"type": "string"}
        },
        "additionalProperties": false
    })
}

/// 母带 `warnings[]` 的逐条形状：⛔ 只声明 `code` + `hint` 这两条**每条来源都有**的键。
#[must_use]
fn render_warning_items() -> Value {
    json!({
        "type": "object",
        "required": ["code", "hint"],
        "properties": {
            "code": {"type": "string", "enum": RENDER_WARNING_CODES.to_vec()},
            "hint": {"type": "string"},
            "message": {"type": "string"},
            "path": {"type": "string"},
            "bytes": {"type": "integer"},
            "ageSecs": {"type": "integer"},
            "removed": {"type": "boolean"}
        }
    })
}

/// `orphanTempFiles[]` 的逐条形状（T-FIX-2020739）：原子落盘临时文件
/// 残留的路径、字节数、未修改秒数与本次是否已清理。open 与母带渲染
/// 回执共用同一份，只在发现残留时出现。
#[must_use]
fn orphan_temp_items() -> Value {
    json!({
        "type": "object",
        "required": ["path", "bytes", "ageSecs", "removed"],
        "properties": {
            "path": {"type": "string"},
            "bytes": {"type": "integer"},
            "ageSecs": {"type": "integer"},
            "removed": {"type": "boolean"}
        }
    })
}

/// s30：把一份**逐键名册**装成对象 schema —— ⛔ 不要用一个大 `json!` 字面量写名册。
#[must_use]
fn roster_typed(types: &[&str], entries: &[(&str, Value)]) -> Value {
    let mut required = Vec::with_capacity(entries.len());
    let mut properties = Map::new();
    for (name, schema) in entries {
        required.push(Value::from(*name));
        properties.insert((*name).to_owned(), (*schema).clone());
    }
    let kind = if types.len() == 1 {
        Value::from(types[0])
    } else {
        Value::Array(types.iter().map(|name| Value::from(*name)).collect())
    };
    json!({
        "type": kind,
        "required": required,
        "properties": properties
    })
}

/// 恒发键的对象名册（`type = "object"`）。
#[must_use]
fn roster(entries: &[(&str, Value)]) -> Value {
    roster_typed(&["object"], entries)
}

/// 可空对象名册（`type = ["object", "null"]`）—— 用于"这条轨没绑采样器"那一类常态缺席。
#[must_use]
fn nullable_roster(entries: &[(&str, Value)]) -> Value {
    roster_typed(&["object", "null"], entries)
}

/// s30：`yeban_edit_automation` 的 `data.lane.points[]` 逐条形状。
#[must_use]
fn resolved_ids_schema() -> Value {
    json!({
        "type": "object",
        "description": "本次调用经名字/序号解析出的身份回显（T-FIX-563）：没有走名字/序号的调用为空对象；走了名字/序号时含解析出的键，值为规范 ULID 字符串",
        "additionalProperties": {"type": "string"}
    })
}

/// ⭐ T-FIX-563：成功回执的下一步建议（`nextStep`）—— 恒为对象。
#[must_use]
fn next_step_schema() -> Value {
    json!({
        "type": "object",
        "description": "下一步建议（T-FIX-563）：提案待合并时给合并工具与 `proposalId`，并带落盘提示（未合并提案随工程保存落盘，须 `yeban_save_project` 才持久化、保存后重开工程会恢复，无需先合并，T-FIX-2016143 / T-FIX-2016915）；改动已落 main 时给建议的 render 下一步。只建议，不自动执行额外副作用",
        "required": ["tool"],
        "properties": {
            "tool": {"type": "string"},
            "proposalId": {"type": "string"},
            "action": {"type": "string", "description": "人话提示：未合并提案随工程保存落盘、保存后重开工程会恢复（无需先合并），未保存就结束会话则丢失"},
            "saveTool": {"type": "string", "description": "落盘工具名（恒 `yeban_save_project`）"},
            "arguments": {"type": "object", "description": "可修正后重试的实参模板（含占位符时须替换后调用）"},
            "needsReplacement": {"type": "boolean", "description": "arguments 是否仍需人工替换/修正后才能重试"},
            "placeholders": {"type": "array", "items": {"type": "string"}},
            "orphanClipIds": {"type": "array", "items": {"type": "string"}}
        },
        "additionalProperties": false
    })
}

/// ⭐ T-FIX-563：`yeban_edit_automation` 的 `nextStep`（可空变体）。
#[must_use]
fn nullable_next_step_schema() -> Value {
    json!({
        "type": ["object", "null"],
        "description": "下一步建议（T-FIX-563）：写成功时给建议的 render 下一步；只读调用为 `null`（没有改动，无需下一步）。只建议，不自动执行额外副作用",
        "required": ["tool"],
        "properties": {
            "tool": {"type": "string"},
            "proposalId": {"type": "string"}
        },
        "additionalProperties": false
    })
}

/// ⭐ s30：`yeban_edit_automation` 的 `data.lane.points[]` 逐条形状。
#[must_use]
fn automation_point_items() -> Value {
    roster(&[
        ("id", json!({"type": "string"})),
        ("tick", json!({"type": "integer"})),
        ("value", json!({"type": ["number", "null"]})),
        (
            "curve",
            json!({
                "type": "string",
                "enum": crate::domain::extension_pure::CURVE_NAMES.to_vec()
            }),
        ),
    ])
}

/// s30：`yeban_query_engine_state` 的 `data.sends[]` 逐条形状。
#[must_use]
fn send_edge_items() -> Value {
    roster(&[
        ("edgeId", json!({"type": "string"})),
        (
            "kind",
            json!({
                "type": "string",
                "const": serde_json::to_value(yeban_model::RoutingKind::SendToAux)
                    .expect("单元枚举序列化不失败"),
            }),
        ),
        ("sourceNode", json!({"type": "string"})),
        ("sourceName", json!({"type": ["string", "null"]})),
        ("destinationNode", json!({"type": "string"})),
        ("destinationName", json!({"type": ["string", "null"]})),
        ("gainDb", json!({"type": ["number", "null"]})),
        ("gainSource", json!({"type": "string"})),
    ])
}

/// 设备种类的词表：⛔ 不手抄，唯一名册是 [`crate::domain::notes::DEVICE_KINDS`]
#[must_use]
fn device_kind_enum() -> Value {
    json!({
        "type": "string",
        "enum": crate::domain::notes::DEVICE_KINDS.to_vec()
    })
}

/// s35：`data.track.devices[].params[]` 七键（此前整条 `track` 是一处裸 `["object","null"]`）。
#[must_use]
fn engine_param_items() -> Value {
    roster(&[
        ("paramIndex", json!({"type": "integer"})),
        ("name", json!({"type": "string"})),
        ("value", json!({"type": ["number", "null"]})),
        ("unit", json!({"type": ["string", "null"]})),
        ("recognised", json!({"type": "boolean"})),
        ("canonicalName", json!({"type": ["string", "null"]})),
        ("effect", json!({"type": ["string", "null"]})),
    ])
}

/// s35：`data.track.devices[]` 十二键（逐台设备一行）。
#[must_use]
fn engine_device_items() -> Value {
    roster(&[
        ("slotIndex", json!({"type": "integer"})),
        ("deviceId", json!({"type": "string"})),
        ("name", json!({"type": "string"})),
        ("kind", device_kind_enum()),
        ("bypassed", json!({"type": "boolean"})),
        ("latencySamples", json!({"type": "integer"})),
        ("paramCount", json!({"type": "integer"})),
        (
            "params",
            json!({"type": "array", "items": engine_param_items()}),
        ),
        ("active", json!({"type": "boolean"})),
        (
            "effects",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        ("recognisedParamCount", json!({"type": "integer"})),
        ("unrecognisedParamCount", json!({"type": "integer"})),
    ])
}

/// s35：`data.track.inserts[]` 九键（每格一行，与 `devices[]` **同源同序**——同一个循环体里 push）。
#[must_use]
fn engine_insert_items() -> Value {
    roster(&[
        ("slotIndex", json!({"type": "integer"})),
        ("deviceId", json!({"type": "string"})),
        ("deviceName", json!({"type": "string"})),
        ("deviceKind", device_kind_enum()),
        ("bypassed", json!({"type": "boolean"})),
        ("active", json!({"type": "boolean"})),
        (
            "effects",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        (
            "recognisedParams",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        (
            "unrecognisedParams",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
    ])
}

/// s35：`yeban_query_engine_state` 的 `data.track` —— 八键（此前是一整处裸 `["object","null"]`）。
#[must_use]
fn query_track() -> Value {
    nullable_roster(&[
        ("id", json!({"type": "string"})),
        ("name", json!({"type": "string"})),
        (
            "kind",
            json!({
                "type": "string",
                "enum": crate::domain::notes::TRACK_KINDS.to_vec()
            }),
        ),
        ("deviceCount", json!({"type": "integer"})),
        ("totalLatencySamples", json!({"type": "integer"})),
        (
            "devices",
            json!({"type": "array", "items": engine_device_items()}),
        ),
        (
            "inserts",
            json!({"type": "array", "items": engine_insert_items()}),
        ),
        (
            "sends",
            json!({"type": "array", "items": send_edge_items()}),
        ),
        ("sidechain", query_track_sidechain()),
    ])
}

/// `data.track.sidechain`：是否具备启用的 key 消费器件 + Sidechain 入边/出边。
#[must_use]
fn query_track_sidechain() -> Value {
    roster(&[
        ("hasEnabledKeyConsumer", json!({"type": "boolean"})),
        (
            "enabledKeyConsumerDeviceIds",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        ("incomingCount", json!({"type": "integer"})),
        ("outgoingCount", json!({"type": "integer"})),
        (
            "incoming",
            json!({"type": "array", "items": {"type": "object"}}),
        ),
        (
            "outgoing",
            json!({"type": "array", "items": {"type": "object"}}),
        ),
    ])
}

/// s35：`data.stateSources` 十六键（此前是裸 `{"type":"object"}` —— 连"有哪些来源"都不肯说）。
#[must_use]
fn state_sources() -> Value {
    let source = || json!({"type": "string"});
    roster(&[
        ("playhead", source()),
        ("sampleRate", source()),
        ("bufferFrames", source()),
        ("devices", source()),
        ("inserts", source()),
        ("sends", source()),
        ("sidechain", source()),
        ("undoCursor", source()),
        ("timecode", source()),
        ("branch", source()),
        ("branchPresent", source()),
        ("readingsRevision", source()),
        ("sceneLaunchesApplied", source()),
        ("historyOps", source()),
        ("historyEstimatedBytes", source()),
        ("historyMaxCommits", source()),
        ("historyPrunedTotal", source()),
    ])
}

/// T-FIX-1085：`data.sources[].sampler.ccGateCensus` 的逐键形状。
#[must_use]
fn cc_gate_census_items() -> Value {
    json!({
        "type": "object",
        "required": ["silentAtDefaultCc", "byGate", "byAmplitude", "ccNumbers"],
        "properties": {
            "silentAtDefaultCc": {"type": "integer", "minimum": 0},
            "byGate": {"type": "integer", "minimum": 0},
            "byAmplitude": {"type": "integer", "minimum": 0},
            "ccNumbers": {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 127}}
        },
        "additionalProperties": false
    })
}

/// s30：`data.sources[].sampler` 那一层（22 键，可空对象）。
#[must_use]
fn sampler_items() -> Value {
    nullable_roster(&[
        ("path", json!({"type": "string"})),
        ("resolvedPath", json!({"type": "string"})),
        ("regions", json!({"type": "integer"})),
        ("silentRegionCount", json!({"type": "integer"})),
        ("ccGateCensus", cc_gate_census_items()),
        ("notes", json!({"type": "integer"})),
        ("notesUnmatched", json!({"type": "integer"})),
        ("notesUsingFileSample", json!({"type": "integer"})),
        ("notesWithoutSample", json!({"type": "integer"})),
        ("notesUsingBuiltinSilence", json!({"type": "integer"})),
        ("notesLooping", json!({"type": "integer"})),
        (
            "sampleSources",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        (
            "sampleFailures",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        ("sampleFramesLoaded", json!({"type": "integer"})),
        ("sampleReadsTruncated", json!({"type": "boolean"})),
        ("regionsWithEnvelope", json!({"type": "integer"})),
        ("decodedSamples", json!({"type": "integer"})),
        (
            "missingSamplePaths",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        (
            "notLoadedSamplePaths",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        (
            "unreadable",
            json!({
                "type": "object",
                "required": ["notFound", "unsupported", "other"],
                "properties": {
                    "notFound": {"type": "integer", "minimum": 0},
                    "unsupported": {"type": "integer", "minimum": 0},
                    "other": {"type": "integer", "minimum": 0}
                },
                "additionalProperties": false
            }),
        ),
        ("voiceSteals", json!({"type": "integer"})),
        ("label", json!({"type": "string"})),
    ])
}

/// s30：`yeban_render_master` 的 `data.sources[]` 逐条形状（15 键），其内
#[must_use]
fn source_items() -> Value {
    roster(&[
        ("node", json!({"type": "string"})),
        ("track", json!({"type": "string"})),
        ("kind", json!({"type": "string"})),
        ("audible", json!({"type": "boolean"})),
        ("notes", json!({"type": "integer"})),
        ("audioClips", json!({"type": "integer"})),
        ("audioClipsUnrendered", json!({"type": "integer"})),
        ("audioClipsGated", json!({"type": "integer"})),
        ("notesSilenced", json!({"type": "integer"})),
        ("notesRatcheted", json!({"type": "integer"})),
        ("ratchetPulses", json!({"type": "integer"})),
        ("endTick", json!({"type": "integer"})),
        ("peak", json!({"type": ["number", "null"]})),
        ("peakDbfs", json!({"type": ["number", "null"]})),
        ("sampler", sampler_items()),
    ])
}

/// s31：`data.request` —— 本次请求的回显（21 键，全部**恒发**）。
#[must_use]
fn render_request_roster() -> Value {
    roster(&[
        ("format", json!({"type": "string"})),
        ("sampleRate", json!({"type": "integer"})),
        ("normalize", json!({"type": "boolean"})),
        ("frames", json!({"type": ["integer", "null"]})),
        ("durationSeconds", json!({"type": ["number", "null"]})),
        ("framesSource", json!({"type": "string"})),
        ("startTick", json!({"type": ["integer", "null"]})),
        ("endTick", json!({"type": ["integer", "null"]})),
        ("targetLufs", json!({"type": ["number", "null"]})),
        ("targetRmsDb", json!({"type": ["number", "null"]})),
        ("masteringClipper", mastering_clipper_roster()),
        ("masteringLimiter", mastering_limiter_roster()),
        ("targetToleranceLu", json!({"type": ["number", "null"]})),
        ("truePeakCeilingDbtp", json!({"type": ["number", "null"]})),
        ("path", json!({"type": ["string", "null"]})),
        ("pathRule", json!({"type": "string"})),
        ("bitDepth", json!({"type": "integer"})),
        ("channels", json!({"type": "integer"})),
        ("contributions", json!({"type": "boolean"})),
        (
            "automationDetail",
            json!({"type": "string", "enum": ["summary", "full"]}),
        ),
        (
            "threads",
            json!({
                "type": ["integer", "null"],
                "minimum": 1,
                "maximum": crate::domain::render::MAX_RENDER_THREADS,
            }),
        ),
        (
            "threadsRequested",
            json!({"type": ["integer", "null"], "minimum": 1}),
        ),
    ])
}

/// `data.renderRange` —— 部分渲染的已解析区间（10 键，钳位时另加
/// `requestedEndTick` / `effectiveEndTick` / `requestedEndFrame` /
/// `clampedFrames`，**条件出现**，且 `endTick` 改报实际生效值：
#[must_use]
fn render_range_roster() -> Value {
    roster(&[
        ("startTick", json!({"type": ["integer", "null"]})),
        ("endTick", json!({"type": ["integer", "null"]})),
        ("startFrame", json!({"type": "integer"})),
        ("endFrame", json!({"type": "integer"})),
        ("frames", json!({"type": "integer"})),
        ("fullFrames", json!({"type": "integer"})),
        ("requestedEndTick", json!({"type": ["integer", "null"]})),
        ("effectiveEndTick", json!({"type": ["integer", "null"]})),
        ("requestedEndFrame", json!({"type": "integer"})),
        ("clampedFrames", json!({"type": "integer"})),
        ("method", json!({"type": "string"})),
        ("statsScope", json!({"type": "string"})),
        ("coldStart", json!({"type": "string"})),
        ("ditherPhase", json!({"type": "string"})),
        // T-FIX-2020566：区间末端尾帧淡出披露（applied/frames/seconds/curve/note）。
        ("tailFade", json!({"type": "object"})),
    ])
}

/// `data.preRoll` —— `preRollSeconds` 的实际处置披露（6 键，条件出现：
/// 区间渲染或显式给了该参数时）。预滚是内部预热，不落盘、不加输出帧。
#[must_use]
fn pre_roll_roster() -> Value {
    roster(&[
        (
            "mode",
            json!({"type": "string", "const": "internalWarmUpDiscarded"}),
        ),
        ("requestedSeconds", json!({"type": ["number", "null"]})),
        ("effectiveSeconds", json!({"type": "number"})),
        ("appliedFrames", json!({"type": "integer"})),
        ("outputFramesAdded", json!({"type": "integer", "const": 0})),
        ("note", json!({"type": "string"})),
    ])
}

/// **空轨点名**（`data.emptySources`，3 键）—— 拼装点唯一
#[must_use]
fn empty_sources_roster() -> Value {
    roster(&[
        ("count", json!({"type": "integer"})),
        (
            "trackIds",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        ("why", json!({"type": "string"})),
    ])
}

/// s31：`data.probability`（5 键）—— 概率触发的实测读数。
#[must_use]
fn probability_roster() -> Value {
    roster(&[
        ("decision", json!({"type": "string"})),
        ("specId", json!({"type": "string"})),
        ("adr", json!({"type": "string"})),
        ("notesSilenced", json!({"type": "integer"})),
        ("rngSeed", json!({"type": "integer"})),
    ])
}

/// s31：`data.ratchet`（8 键）。拼装点同上（`map.insert("ratchet", …)`）。
#[must_use]
fn ratchet_roster() -> Value {
    roster(&[
        ("grid", json!({"type": "string"})),
        ("specId", json!({"type": "string"})),
        ("engineParity", json!({"type": "string"})),
        ("ruling", json!({"type": "string"})),
        ("minPerNote", json!({"type": "integer"})),
        ("notesExpanded", json!({"type": "integer"})),
        ("pulses", json!({"type": "integer"})),
        ("maxPerNote", json!({"type": "integer"})),
    ])
}

/// s31：`data.audio`（9 键）。拼装点唯一（`map.insert("audio", …)`）。
#[must_use]
fn audio_roster() -> Value {
    roster(&[
        ("wired", json!({"type": "boolean", "const": true})),
        ("clipsRendered", json!({"type": "integer"})),
        ("clipsUnrendered", json!({"type": "integer"})),
        ("assetsReferenced", json!({"type": "integer"})),
        (
            "assets",
            json!({"type": "array", "items": audio_asset_items()}),
        ),
        ("supported", json!({"type": "string"})),
        ("unsupported", json!({"type": "string"})),
        ("resampler", resampler_roster()),
        ("bitExactness", bit_exactness_roster()),
    ])
}

/// s31：`data.audio.resampler`（3 键，全字符串）。
#[must_use]
fn resampler_roster() -> Value {
    roster(&[
        ("method", json!({"type": "string"})),
        ("specId", json!({"type": "string"})),
        ("adr", json!({"type": "string"})),
    ])
}

/// s31：`data.audio.bitExactness`（2 键，全字符串）—— D32 的"承诺到哪一层"。
#[must_use]
fn bit_exactness_roster() -> Value {
    roster(&[
        ("identityRate", json!({"type": "string"})),
        ("resampled", json!({"type": "string"})),
    ])
}

/// s31：`data.audio.assets[]` 逐条形状（17 键，**恒发**；字段表里只有两个 `Option`）。
#[must_use]
fn audio_asset_items() -> Value {
    roster(&[
        ("hash", json!({"type": "string"})),
        ("bytesPresent", json!({"type": "boolean"})),
        ("declaredInIndex", json!({"type": "boolean"})),
        ("container", json!({"type": "string"})),
        ("pcmFormat", json!({"type": "string"})),
        ("sourceChannels", json!({"type": "integer"})),
        ("sourceSampleRate", json!({"type": "integer"})),
        ("sourceFrames", json!({"type": "integer"})),
        ("targetSampleRate", json!({"type": "integer"})),
        ("resampled", json!({"type": "boolean"})),
        ("channelLayout", json!({"type": "string"})),
        ("encoderDelayFrames", json!({"type": ["integer", "null"]})),
        ("encoderPaddingFrames", json!({"type": ["integer", "null"]})),
        ("trimmedFrames", json!({"type": "integer"})),
        ("renderedFrames", json!({"type": "integer"})),
        ("bytes", json!({"type": "integer"})),
        ("clips", json!({"type": "integer"})),
    ])
}

/// s31：`data.peak`（8 键）。拼装点唯一（`map.insert("peak", …)`）。
#[must_use]
fn peak_roster() -> Value {
    roster(&[
        ("before", json!({"type": ["number", "null"]})),
        ("after", json!({"type": ["number", "null"]})),
        ("target", json!({"type": ["number", "null"]})),
        ("unit", json!({"type": "string"})),
        ("semantics", json!({"type": "string"})),
        ("domain", json!({"type": "string"})),
        ("truePeakDbtp", json!({"type": ["number", "null"]})),
        (
            "truePeakOversampling",
            json!({"type": "integer", "const": 16}),
        ),
    ])
}

/// s31：`data.normalize`（5 键）。拼装点唯一（`map.insert("normalize", …)`）。
#[must_use]
fn normalize_roster() -> Value {
    roster(&[
        ("requested", json!({"type": "boolean"})),
        ("applied", json!({"type": "boolean"})),
        ("target", json!({"type": ["number", "null"]})),
        ("domain", json!({"type": "string"})),
        ("note", json!({"type": ["string", "null"]})),
    ])
}

/// C-1 遗留：`masteringClipper` 回显对象（6 键，全数字）。
#[must_use]
fn mastering_clipper_roster() -> Value {
    nullable_roster(&[
        ("driveDb", json!({"type": "number"})),
        ("ceilingDb", json!({"type": "number"})),
        ("kneeDb", json!({"type": "number"})),
        ("mix", json!({"type": "number"})),
        ("oversample", json!({"type": "number"})),
        ("curve", json!({"type": "number"})),
    ])
}

/// 母带前瞻真峰值砖墙限幅器回显对象（5 键）。
#[must_use]
fn mastering_limiter_roster() -> Value {
    nullable_roster(&[
        ("thresholdDb", json!({"type": "number"})),
        ("ceilingDb", json!({"type": "number"})),
        ("releaseMs", json!({"type": "number"})),
        ("lookahead", json!({"type": "number"})),
        ("truePeak", json!({"type": "boolean"})),
    ])
}

/// s31：`data.loudness`（17 键）。拼装点唯一（`LoudnessTarget::to_value`）。
#[must_use]
fn loudness_roster() -> Value {
    roster(&[
        ("targetLufs", json!({"type": ["number", "null"]})),
        ("toleranceLu", json!({"type": ["number", "null"]})),
        (
            "measuredIntegratedLufs",
            json!({"type": ["number", "null"]}),
        ),
        ("deltaLu", json!({"type": ["number", "null"]})),
        (
            "verdict",
            json!({
                "type": "string",
                "enum": crate::domain::render::VERDICT_VALUES.to_vec()
            }),
        ),
        ("measured", json!({"type": "boolean"})),
        ("measurementNote", json!({"type": ["string", "null"]})),
        ("appliedGainDb", json!({"type": ["number", "null"]})),
        (
            "gainBound",
            json!({
                "type": ["string", "null"],
                "enum": crate::domain::render::BOUND_VALUES
                    .iter()
                    .map(|name| Value::from(*name))
                    .chain(std::iter::once(Value::Null))
                    .collect::<Vec<_>>()
            }),
        ),
        ("beforeGainLufs", json!({"type": ["number", "null"]})),
        ("truePeakCeilingDbtp", json!({"type": ["number", "null"]})),
        ("masteringClipper", mastering_clipper_roster()),
        ("masteringLimiter", mastering_limiter_roster()),
        ("crestReductionDb", json!({"type": ["number", "null"]})),
        (
            "reachableIntegratedLufs",
            json!({"type": ["number", "null"]}),
        ),
        ("reachability", reachability_roster()),
        ("algorithm", json!({"type": "string"})),
        ("implementation", json!({"type": "string"})),
        ("specId", json!({"type": "string"})),
        (
            "specSilentOnTolerance",
            json!({"type": "boolean", "const": true}),
        ),
    ])
}

/// T-FIX-49：`data.loudness.reachability`（8 键，**可空**）。
#[must_use]
fn reachability_roster() -> Value {
    nullable_roster(&[
        ("targetLufs", json!({"type": "number"})),
        ("reachableIntegratedLufs", json!({"type": "number"})),
        ("shortfallDb", json!({"type": "number"})),
        (
            "cause",
            json!({
                "type": "string",
                "enum": crate::domain::render::REACHABILITY_CAUSE_VALUES.to_vec()
            }),
        ),
        ("clipperMix", json!({"type": ["number", "null"]})),
        ("truePeakCeilingDbtp", json!({"type": ["number", "null"]})),
        ("message", json!({"type": "string"})),
        (
            "remedies",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
    ])
}

/// s31：`data.bwf`（6 键，全字符串）。拼装点唯一（`map.insert("bwf", …)`）。
#[must_use]
fn bwf_roster() -> Value {
    roster(&[
        ("originator", json!({"type": "string"})),
        ("originatorReference", json!({"type": "string"})),
        ("originationDate", json!({"type": "string"})),
        ("originationTime", json!({"type": "string"})),
        ("codingHistory", json!({"type": "string"})),
        ("loudness", json!({"type": "string"})),
    ])
}

/// s31：`data.midiSource`（7 键）。拼装点唯一（`map.insert("midiSource", …)`，`#251`/`#268`）。
#[must_use]
fn midi_source_roster() -> Value {
    roster(&[
        ("kind", json!({"type": "string"})),
        ("label", json!({"type": "string"})),
        ("engineTimbre", json!({"type": "boolean", "const": true})),
        ("adr", json!({"type": "string"})),
        ("engine", json!({"type": "string"})),
        ("note", json!({"type": "string"})),
        ("appliesTo", json!({"type": "string"})),
    ])
}

/// s31：`data.contributions[]` 逐条形状（5 键，**恒发**）。
#[must_use]
fn contribution_items() -> Value {
    roster(&[
        ("trackId", json!({"type": "string"})),
        ("name", json!({"type": "string"})),
        ("alreadyMuted", json!({"type": "boolean"})),
        ("deltaRmsDbfs", json!({"type": ["number", "null"]})),
        ("deltaPeakDbfs", json!({"type": ["number", "null"]})),
    ])
}

/// s31：`data.contributionsBasis`（8 键）。拼装点唯一（`ADR-0020` 那段 `if let Some(rows)`）。
#[must_use]
fn contributions_basis_roster() -> Value {
    roster(&[
        ("method", json!({"type": "string"})),
        ("metric", json!({"type": "string"})),
        ("domain", json!({"type": "string"})),
        ("normalize", json!({"type": "boolean", "const": false})),
        ("frames", json!({"type": "integer"})),
        ("renders", json!({"type": "integer"})),
        ("nullMeans", json!({"type": "string"})),
        ("doesNotProve", json!({"type": "string"})),
    ])
}

/// s32：`data.automation`（19 恒发键 + `appliedDeviceParamNames`）——
/// 音量自动化的**逐泳道读数**。静态名册只在 `automationDetail:"full"`
/// 时随回执返回，summary 折叠（const 全量仍在此声明，供 tools/list 发现），
/// 故它在 properties 中声明但不进 required。
#[must_use]
fn automation_roster() -> Value {
    let mut schema = roster(&[
        ("wired", json!({"type": "boolean", "const": true})),
        ("evaluator", json!({"type": "string"})),
        (
            "targetsSupported",
            json!({
                "type": "array",
                "const": serde_json::json!(crate::domain::render::TARGETS_SUPPORTED)
            }),
        ),
        (
            "targetsUnsupported",
            json!({
                "type": "array",
                "const": serde_json::json!(crate::domain::render::TARGETS_UNSUPPORTED)
            }),
        ),
        (
            "appliedDeviceParamNames",
            json!({
                "type": "array",
                "const": serde_json::json!(yeban_render::automation::APPLIED_DEVICE_PARAM_NAMES)
            }),
        ),
        ("granularity", automation_granularity_roster()),
        ("domainTransfer", automation_domain_transfer_roster()),
        ("smoother", json!({"type": "string"})),
        ("timeConstantSeconds", json!({"type": "number"})),
        (
            "detail",
            json!({"type": "string", "enum": ["summary", "full"]}),
        ),
        ("tracksTotal", json!({"type": "integer"})),
        ("tracksReturned", json!({"type": "integer"})),
        ("tracksOmitted", json!({"type": "integer"})),
        ("tracksOmittedLanes", json!({"type": "integer"})),
        ("detailHint", json!({"type": "string"})),
        ("lanes", json!({"type": "integer"})),
        ("evaluableLanes", json!({"type": "integer"})),
        ("appliedLanes", json!({"type": "integer"})),
        ("unsupportedLanes", json!({"type": "integer"})),
        (
            "tracks",
            json!({"type": "array", "items": automation_track_items()}),
        ),
    ]);
    if let Some(Value::Array(required)) = schema.get_mut("required") {
        required.retain(|name| name.as_str() != Some("appliedDeviceParamNames"));
    }
    schema
}

/// s32：`data.automation.granularity`（3 键）。`blockSize` 是定长整数 ⇒ 指到
#[must_use]
fn automation_granularity_roster() -> Value {
    roster(&[
        (
            "blockSize",
            json!({
                "type": "integer",
                "const": serde_json::json!(yeban_render::render::L1_BLOCK_SIZE)
            }),
        ),
        ("curve", json!({"type": "string"})),
        ("smoothing", json!({"type": "string"})),
    ])
}

/// s32：`data.automation.domainTransfer`（3 键）—— 全三条都是口径散文 ⇒ 只声明类型。
#[must_use]
fn automation_domain_transfer_roster() -> Value {
    roster(&[
        ("ratio", json!({"type": "string"})),
        ("adr", json!({"type": "string"})),
        ("denominator", json!({"type": "string"})),
    ])
}

/// s32：`data.automation.tracks[]`（3 键）。拼装点 = `AutomationTrackReport::to_value`；
#[must_use]
fn automation_track_items() -> Value {
    roster(&[
        ("node", json!({"type": "string"})),
        ("track", json!({"type": "string"})),
        (
            "lanes",
            json!({"type": "array", "items": automation_lane_items()}),
        ),
    ])
}

/// s32：`data.automation.tracks[].lanes[]`（15 键）。
#[must_use]
fn automation_lane_items() -> Value {
    roster(&[
        (
            "target",
            json!({
                "type": "string",
                "enum": crate::domain::render::TARGET_VALUES.to_vec()
            }),
        ),
        ("points", json!({"type": "integer"})),
        ("readEnabled", json!({"type": "boolean"})),
        (
            "writeMode",
            json!({
                "type": "string",
                "enum": crate::domain::notes::LANE_WRITE_MODES.to_vec()
            }),
        ),
        ("staticValue", json!({"type": ["number", "null"]})),
        ("supported", json!({"type": "boolean"})),
        ("evaluable", json!({"type": "boolean"})),
        ("applied", json!({"type": "boolean"})),
        ("firstTick", json!({"type": ["integer", "null"]})),
        ("lastTick", json!({"type": ["integer", "null"]})),
        ("firstValue", json!({"type": ["number", "null"]})),
        ("lastValue", json!({"type": ["number", "null"]})),
        ("resolvedDeviceId", json!({"type": ["string", "null"]})),
        ("resolvedParamName", json!({"type": ["string", "null"]})),
        ("unresolved", json!({"type": ["string", "null"]})),
    ])
}

/// s34：`data.willCreate` 的**一份**名册，喂三个提案类工具（六条清单逐键声明）。
#[must_use]
fn will_create_roster() -> Value {
    roster(&[
        ("opCount", json!({"type": "integer"})),
        ("noteCount", json!({"type": "integer"})),
        (
            "opKinds",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        (
            "sections",
            json!({"type": "array", "items": will_create_section_items()}),
        ),
        (
            "tracks",
            json!({"type": "array", "items": will_create_track_items()}),
        ),
        (
            "clipPoolEntries",
            json!({"type": "array", "items": will_create_clip_items()}),
        ),
        (
            "placements",
            json!({"type": "array", "items": will_create_placement_items()}),
        ),
        (
            "routingNodes",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        (
            "routingEdges",
            json!({"type": "array", "items": will_create_routing_edge_items()}),
        ),
    ])
}

/// `willCreate.sections[]`（4 键）。拼装点 = `summarize_ops` 的 `Op::SetSection` 臂；
/// 只列本次新建的段落（`old_section == None`）；rename/color/move 等更新不进本名册。
#[must_use]
fn will_create_section_items() -> Value {
    roster(&[
        ("id", json!({"type": "string"})),
        ("name", json!({"type": "string"})),
        ("startTick", json!({"type": "integer"})),
        ("endTick", json!({"type": "integer"})),
    ])
}

/// `willCreate.tracks[]`（3 键）。拼装点 = `summarize_ops` 的 `Op::AddTrack` 臂。
#[must_use]
fn will_create_track_items() -> Value {
    roster(&[
        ("id", json!({"type": "string"})),
        ("name", json!({"type": "string"})),
        (
            "kind",
            json!({
                "type": "string",
                "enum": crate::domain::notes::TRACK_KINDS.to_vec()
            }),
        ),
    ])
}

/// `willCreate.clipPoolEntries[]`（3 键）。拼装点 = `summarize_ops` 的 `Op::AddClip` 臂；
#[must_use]
fn will_create_clip_items() -> Value {
    roster(&[
        ("id", json!({"type": "string"})),
        ("name", json!({"type": "string"})),
        ("notes", json!({"type": "integer"})),
    ])
}

/// `willCreate.placements[]`（5 键）。拼装点 = `summarize_ops` 的 `Op::AddClipPlacement` 臂。
#[must_use]
fn will_create_placement_items() -> Value {
    roster(&[
        ("id", json!({"type": "string"})),
        ("trackId", json!({"type": "string"})),
        ("clipId", json!({"type": "string"})),
        ("startTick", json!({"type": "integer"})),
        ("durationTicks", json!({"type": "integer"})),
    ])
}

/// `willCreate.routingEdges[]`（5 键）。拼装点 = `summarize_ops` 的 `Op::ConnectRouting` 臂。
#[must_use]
fn will_create_routing_edge_items() -> Value {
    roster(&[
        ("id", json!({"type": "string"})),
        ("sourceNode", json!({"type": "string"})),
        ("destinationNode", json!({"type": "string"})),
        ("kind", json!({"type": "string"})),
        ("gainDb", json!({"type": ["number", "null"]})),
    ])
}

/// `soundSources[]`（4 键，T-FIX-654）。拼装点 = `section_build::sound_source_record`
#[must_use]
fn sound_source_items() -> Value {
    roster(&[
        ("trackId", json!({"type": "string"})),
        (
            "kind",
            json!({
                "type": "string",
                "enum": ["default-instrument", "drum-machine", "existing"]
            }),
        ),
        ("deviceId", json!({"type": ["string", "null"]})),
        ("detail", json!({"type": "string"})),
    ])
}

/// `yeban_propose_section` 的成功响应 `data`（创作面提案，与 [`edit_notes`] 同拼装点
fn propose_section() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_propose_section 成功响应的 data",
            "缺省形状: `pendingMerge:true` / `projectUnchanged:true` / `mergeTool:\"yeban_merge_proposal\"`。**两种成功形状** (按 `autoMerge` 分支): `autoMerge:true` 时多出 `autoMerged` (恒 `true`) 与 `merge` (= `yeban_merge_proposal` 的全字段回执, 不含嵌套 `commitModel`), 并翻值 `pendingMerge` / `projectUnchanged` → `false`、`mergeTool` → `\"applied-in-process:autoMerge\"`; `autoMerged`/`merge` 不进 `required`。`proposal` 缺省是**摘要**, 仅 `includeOps:true` 时多一个 `ops` 键。`warnings[]` 与 `yeban_edit_notes` 同一份 plan 阶段读数, 可能为空数组。`soundSources[]` 逐条说明每条生成轨的音源（`kind` 三值：`default-instrument` / `drum-machine` / `existing`），恒带。`resolvedParams[]` 回显 theory 路径解析后的结果（`{name,value}`：`scale` / `progression` / `chords`，逐条含 `bar`/`startTick`/`durationTicks`/`root`/`symbol`/`degree`），`materialSource:\"project\"` 时为空数组（恒带）。`resolvedIds` 恒带（本工具不解析名字/序号，恒为空对象）；`nextStep` 恒带（待合并时给合并工具与 `proposalId`，已落 main 时给渲染建议）。`willCreate.sections[]` 只列本次新建的段落，`setSection` 的更新不进该名册。",
        ),
        &[
            "created",
            "projectUnchanged",
            "pendingMerge",
            "mergeTool",
            "projectDigest",
            "unwired",
            "willCreate",
            "warnings",
            "proposal",
            "samplerWarnings",
            "soundSources",
        ],
        json!({
            "created": {"type": "boolean"},
            "projectUnchanged": {"type": "boolean"},
            "pendingMerge": {"type": "boolean"},
            "mergeTool": {"type": "string"},
            "projectDigest": {"type": "string"},
            "unwired": {"type": "array", "items": {"type": "string"}},
            "willCreate": will_create_roster(),
            "warnings": {"type": "array", "items": proposal_warning_items()},
            "proposal": proposal_detail_schema(),
            "samplerWarnings": {"type": "array", "items": missing_sample_items()},
            "soundSources": {"type": "array", "items": sound_source_items()},
            "resolvedParams": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["name", "value"],
                    "properties": {
                        "name": {"type": "string"},
                        "value": {}
                    },
                    "additionalProperties": false
                }
            },
            "autoMerged": {"type": "boolean"},
            "merge": merge_shape_roster(),
            "resolvedIds": resolved_ids_schema(),
            "nextStep": next_step_schema()
        }),
    ))
}

/// `yeban_edit_notes`（以及其余两个提案类工具）的成功响应 `data`。
fn edit_notes() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_edit_notes 成功响应的 data",
            "缺省形状 `pendingMerge:true` / `projectUnchanged:true` / `mergeTool:\"yeban_merge_proposal\"`。`proposal` 为摘要；`includeOps:true` 时多 `ops`。两种成功形状：`autoMerge:true` 时多 `autoMerged`（true）与 `merge`（`yeban_merge_proposal` 全字段回执，不含嵌套 `commitModel`），并把 `pendingMerge`/`projectUnchanged` 翻为 false、`mergeTool` 改为 `\"applied-in-process:autoMerge\"`；`autoMerged`/`merge` 不进 required。`warnings[]` 报非阻断：`unrecognisedEffectParam`（带 `knownParams`）/`deviceOnSilentTrack`/`zeroVelocityNote`/`zeroVelocityRevived`/`setParamDeltaClamped`（`setParam` 的 `delta` 结果越界被钳位到边界时恒发，三条泳道同形，带 `lane`/`clamped:true`/`previousValue`/`requestedValue`/`appliedValue`/`delta`/`opIndex`（提交的 `ops[]` 下标，`opIndexBasis:\"submittedOps\"`，不是 `opSummary` 下标）/`noOp`（钳位后与当前值相同被丢弃时为 true，该下标在 `opSummary` 里不存在），设备参数另带 `deviceId`/`paramName`；同值丢弃另有 `noOp` warning 带 `count` 与被丢弃的提交下标 `opIndices`（上限 16，超限只带前 4 个样本与 `opIndicesTruncated`）；提案 `title` 只数有效 op，与 `opCount`/`opSummary` 同口径），可为空。`resolvedParams` 回显 `setParam` 命中：三条泳道（`TrackVolume`/`TrackPan`/`DeviceParam`）逐条带 `lane`/`trackId`/`previousValue`（写入前）与 `appliedValue`（写入后，钳位后实际值），设备参数另带 `deviceId`/`slotIndex`/`paramIndex`/`resolvedParamName`；`delta` 模式另带请求的 `delta`；发生钳位时再带 `clamped:true`/`requestedValue`。与当前值相同的 `setParam`（含 `delta:0`）不建提交，整批同值时返回 `applied:false`/`unchanged:true`/`noOpCount` 与 `noOp` warning。`clip:{clipId,name,kind,noteCount,endTick}` 与 `placement:{trackId,placementId,clipId,startTick,durationTicks,loop}` 是条件读数，不声明进 `properties`；`placement.add` + `autoMerge:true` 落地后顶层 `createdPlacementId` 等于 `willCreate.placements[0].id`，可立即 move/fade；未合并或 `dryRun` 不带。`insertedDeviceIds` 回显本批分配的 deviceId（恒带，无插入时为空数组）。`createdTrackIds` 回显本批新建音轨的身份（包括省略 trackId 时的服务端派生值；恒带，无新增时为空数组）。`willCreate.noteCount` 是音符总数；`willCreate.opCount` 是**编译后模型 op 数**。`disconnectRouting` 删边时顶层与 `proposal` 带 `removedEdges[]`（逐边 edgeId/edgeKind/sourceNode/destinationNode/gainDb）与 `disconnectedRoutingEdgeCount`（截断时另带 `removedEdgesTruncated:true`，计数恒为总数）；纯删边批次 `created:false`、`proposalCreated:true`。； 只列本次新建的段落， 的 rename/color/move 更新不进该名册。",
        ),
        &[
            "created",
            "projectUnchanged",
            "pendingMerge",
            "mergeTool",
            "projectDigest",
            "unwired",
            "willCreate",
            "warnings",
            "insertedDeviceIds",
            "proposal",
            "samplerWarnings",
        ],
        json!({
            "created": {"type": "boolean"},
            "projectUnchanged": {"type": "boolean"},
            "pendingMerge": {"type": "boolean"},
            "mergeTool": {"type": "string"},
            "projectDigest": {"type": "string"},
            "unwired": {"type": "array", "items": {"type": "string"}},
            "willCreate": will_create_roster(),
            "warnings": {
                "type": "array",
                "items": proposal_warning_items()
            },
            "affectedNoteCount": {"type": "integer", "minimum": 0, "description": "本批实际改动的唯一音符数（与 changedNoteCount 同口径）；整片段 transposeClip/shiftClip 按片段内音符计数，共享该片段的多个 placement 不重复计数"},
            "changedNoteCount": {"type": "integer", "minimum": 0},
            "unchangedNoteCount": {"type": "integer", "minimum": 0},
            "clampedNoteCount": {"type": "integer", "minimum": 0, "description": "服务端把越界 velocity 钳回合法区间的音符数；velocity 越界输入整批响亮拒绝而非钳制，合法边界 0 与 127 不计入，成功回执恒为 0"},
            "zeroVelocityCount": {"type": "integer", "minimum": 0},
            "zeroVelocityRevivedCount": {"type": "integer", "minimum": 0},
            "insertedDeviceIds": {"type": "array", "items": {"type": "string"}},
            "createdTrackIds": {"type": "array", "items": {"type": "string"}},
            "proposalCreated": {"type": "boolean"},
            "placementResults": {
                "type": "array",
                "description": "批量 placementIds move/remove 逐项结果（至多 8 条，placementResultCount 为总数，placementResultsTruncated 标截断）：placementId/success/action 与受影响 cue（cueNumber/cueName）、重叠冲突（overlaps[].otherPlacementId）身份；structuredContent 同步带此字段",
                "items": {"type": "object"}
            },
            "placementResultCount": {"type": "integer", "minimum": 0},
            "placementResultsTruncated": {"type": "boolean"},
            "removedEdges": {"type": "array", "items": removed_edge_items()},
            "disconnectedRoutingEdgeCount": {"type": "integer", "minimum": 0},
            "removedEdgesTruncated": {"type": "boolean"},
            "proposal": proposal_detail_schema(),
            "samplerWarnings": {"type": "array", "items": missing_sample_items()},
            "autoMerged": {"type": "boolean"},
            "merge": merge_shape_roster(),
            "resolvedParams": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["lane", "trackId", "previousValue", "appliedValue"],
                    "properties": {
                        "lane": {"type": "string"},
                        "trackId": {"type": "string"},
                        "deviceId": {"type": "string"},
                        "slotIndex": {"type": "integer", "minimum": 0},
                        "paramIndex": {"type": "integer", "minimum": 0},
                        "resolvedParamName": {"type": "string"},
                        "previousValue": {"type": "number"},
                        "appliedValue": {"type": "number"},
                        "delta": {"type": "number"},
                        "clamped": {"type": "boolean"},
                        "requestedValue": {"type": "number"}
                    },
                    "additionalProperties": false
                }
            },
            "resolvedIds": resolved_ids_schema(),
            "nextStep": next_step_schema(),
            "addedNotes": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["noteId", "pitch", "startTick", "durationTicks", "velocity"],
                    "properties": {
                        "noteId": {"type": "string"},
                        "pitch": {"type": "integer", "minimum": 0, "maximum": 127},
                        "startTick": {"type": "integer", "minimum": 0},
                        "durationTicks": {"type": "integer", "minimum": 1},
                        "velocity": {"type": "integer", "minimum": 0, "maximum": 127}
                    },
                    "additionalProperties": false
                }
            }
        }),
    ))
}

/// `yeban_set_macro` 的成功响应 `data`（第三个提案类工具，与 [`edit_notes`] /
fn set_macro() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_set_macro 成功响应的 data",
            "宏调整展开为级联自动化 op 后走**同一条**提案路径 ⇒ 形状与 `yeban_edit_notes` 相同: 缺省 `pendingMerge:true` / `projectUnchanged:true`; `autoMerge:true` 时多出 `autoMerged` / `merge` 并翻值。`willCreate` 与另两个提案类工具共用同一份名册: 宏展开的是自动化类 op ⇒ 六条清单恒为空数组, 但八个键恒在; `opKinds` 反映宏展开的自动化形态。`proposal` 缺省是摘要, 仅 `includeOps:true` 时多 `ops` 一键。与当前宏值相同（含 0.0→-0.0、相同 mappings 替换、清空已空 mappings）且级联点已就位时不建提交，返回 `applied:false`/`unchanged:true`/`projectUnchanged:true`/`created:false`/`proposalCreated:false`/`pendingMerge:false`/`opCount:0`/`noOpCount`/`commitCount` 与 `noOp` warning（无 `proposal`/`willCreate`/`samplerWarnings`/`unwired`/`mergeTool`）",
        ),
        &[
            "created",
            "projectUnchanged",
            "pendingMerge",
            "mergeTool",
            "projectDigest",
            "unwired",
            "willCreate",
            "warnings",
            "proposal",
            "samplerWarnings",
        ],
        json!({
            "created": {"type": "boolean"},
            "projectUnchanged": {"type": "boolean"},
            "pendingMerge": {"type": "boolean"},
            "mergeTool": {"type": "string"},
            "projectDigest": {"type": "string"},
            "unwired": {"type": "array", "items": {"type": "string"}},
            "willCreate": will_create_roster(),
            "warnings": {"type": "array", "items": proposal_warning_items()},
            "proposal": proposal_detail_schema(),
            "samplerWarnings": {"type": "array", "items": missing_sample_items()},
            "autoMerged": {"type": "boolean"},
            "merge": merge_shape_roster(),
            "resolvedIds": resolved_ids_schema(),
            "nextStep": next_step_schema(),
            "applied": {"type": "boolean"},
            "unchanged": {"type": "boolean"},
            "proposalCreated": {"type": "boolean"},
            "opCount": {"type": "integer", "minimum": 0},
            "noOpCount": {"type": "integer", "minimum": 0},
            "commitCount": {"type": "integer", "minimum": 0},
            "trackId": {"type": "string"},
            "macroIndex": {"type": "integer", "minimum": 0},
            "value": {"type": "number"}
        }),
    ))
}

/// s33：`data.merge` 那一槽与 [`merge_proposal`] 的**同一份**形状体（键集合逐字同源）。
#[must_use]
fn merge_shape_properties() -> Value {
    json!({
        "merged": {"type": "boolean"},
        "alreadyMerged": {"type": "boolean"},
        "appliedOps": {"type": "integer"},
        "baseCommitMoved": {"type": "boolean"},
        "persisted": {
            "type": "boolean",
            "description": "合并后的活跃工程是否已落盘。`false` 表示只改了内存态，必须按 `nextStep` 调 `yeban_save_project`；`true` 表示当前没有未保存改动"
        },
        "nextStep": nullable_roster(&[
            ("action", json!({"type": "string"})),
            ("tool", json!({"type": "string", "const": "yeban_save_project"})),
            ("arguments", json!({"type": "object"})),
        ]),
        "projectDigest": {"type": ["string", "null"]},
        "commit": {
            "type": "object",
            "required": [
                "id", "branch", "message", "atomicBatch",
                "parents", "parentCount", "isMerge", "depth"
            ],
            "properties": {
                "id": {"type": "string"},
                "branch": {"type": "string"},
                "message": {"type": "string"},
                "atomicBatch": {"type": "boolean"},
                "parents": {"type": "array", "items": {"type": "string"}},
                "parentCount": {"type": "integer"},
                "isMerge": {"type": "boolean"},
                "depth": {"type": "integer"}
            }
        },
        "remainingPendingProposals": {
            "type": "object",
            "description": "合并后仍未合并的兄弟提案披露（count/limit/proposals[] 含 status/baseCommitMoved/conflict；limit 恒为条目实际披露上限 32，条目有界，proposalsTruncated 明示截断）"
        },
        "proposal": proposal_detail_schema(),
        "removedEdges": {"type": "array", "items": removed_edge_items()},
        "disconnectedRoutingEdgeCount": {"type": "integer", "minimum": 0},
        "removedEdgesTruncated": {"type": "boolean"}
    })
}

/// s33：三个提案类工具里 `data.merge` 那一槽（此前是**三处**裸 `{"type":"object"}`）。
#[must_use]
fn merge_shape_roster() -> Value {
    json!({
        "type": "object",
        "description": "`autoMerge:true` 时才出现的一键，逐字等于 `yeban_merge_proposal` 成功响应的 `data`（除 `commitModel`）；合并的是本次刚创建的提案，九个键恒发。",
        "required": [
            "merged",
            "alreadyMerged",
            "appliedOps",
            "baseCommitMoved",
            "persisted",
            "projectDigest",
            "commit",
            "proposal",
            "nextStep"
        ],
        "properties": merge_shape_properties()
    })
}

/// `yeban_merge_proposal` 的成功响应 `data`（**两种形状**）。
fn merge_proposal() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_merge_proposal 成功响应的 data",
            "正常合并: `commit` 是**多父合并提交**, `baseCommitMoved` 说明基线是否移动过。`persisted` 是落盘真话: `false` 时 `nextStep` 给出可执行的 `yeban_save_project` 调用；`true` 时 `nextStep:null`。**merge 只改活跃工程内存态，不能把 `merged:true` 当成文件已更新**。幂等合并 (`alreadyMerged:true`) 返回**更短**的形状: 只有 `merged` / `alreadyMerged` / `appliedOps` / `persisted` / `nextStep` / `proposal` ⇒ `commit` / `baseCommitMoved` / `projectDigest` 不在 `required` 里",
        ),
        &[
            "merged",
            "alreadyMerged",
            "appliedOps",
            "persisted",
            "nextStep",
            "proposal",
        ],
        merge_shape_properties(),
    ))
}

/// `yeban_reject_proposal` 的成功响应 `data`（**两种形状**，口径同 [`merge_proposal`]）。
fn reject_proposal() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_reject_proposal 成功响应的 data",
            "只改记录、**绝不**删除。两种形状: 对**已经**被拒绝的提案再拒一次 ⇒ 短形状 (只有 `rejected` / `alreadyRejected` / `persisted` / `nextStep` / `proposal` 摘要); 真的拒绝一次 ⇒ 长形状 (多出 `archived` 与 `reason`, 且 `proposal` 换成**完整载荷**, 无条件带 `ops`) ⇒ `archived` / `reason` 不进 `required`。`rejected` 两形状都恒 `true`。已合并的提案走**失败**回执 (`Conflict`)。`commitModel` = `none` (拒绝不产生工程提交)",
        ),
        &[
            "rejected",
            "alreadyRejected",
            "persisted",
            "nextStep",
            "proposal",
        ],
        json!({
            "rejected": {"type": "boolean", "const": true},
            "alreadyRejected": {"type": "boolean"},
            "archived": {"type": "boolean", "const": true},
            "reason": {"type": "string"},
            "persisted": {
                "type": "boolean",
                "description": "拒绝后的活跃工程是否已落盘。false 表示只改了内存记录，必须按 nextStep 调 yeban_save_project，否则 discard-close 后提案会复活为 open；true 表示当前没有未保存改动"
            },
            "nextStep": nullable_roster(&[
                ("action", json!({"type": "string"})),
                ("tool", json!({"type": "string", "const": "yeban_save_project"})),
                ("arguments", json!({"type": "object"})),
            ]),
            "remainingPendingProposals": {"type": "object"},
            "proposal": proposal_detail_schema()
        }),
    ))
}

/// `yeban_list_proposals` 的成功响应 `data`（T-FIX-2020517）：条目数组
/// `proposals` 是载荷本体，每条是提案摘要加 `index` / `baseCommitMoved` /
/// `conflict` 三个清单读数；计数口径见工具摘要。无活跃工程时同形，
/// `proposals` 为空且 `activeProject:false`。
fn list_proposals() -> Value {
    let mut entry = proposal_summary_schema();
    if let Value::Object(map) = &mut entry {
        if let Some(Value::Array(required)) = map.get_mut("required") {
            for name in ["index", "baseCommitMoved", "conflict"] {
                required.push(Value::from(name));
            }
        }
        if let Some(Value::Object(properties)) = map.get_mut("properties") {
            properties.insert("index".to_owned(), json!({"type": "integer"}));
            properties.insert("baseCommitMoved".to_owned(), json!({"type": "boolean"}));
            properties.insert("conflict".to_owned(), json!({"type": "boolean"}));
        }
    }
    with_commit_model(finish(
        envelope(
            "yeban_list_proposals 成功响应的 data",
            "`proposals` 条目数组恒在（无未合并提案或无活跃工程时为空数组），每条带 `proposalId` / `kind` / `title` / `status` 等摘要字段与 `index` / `baseCommitMoved` / `conflict`。`openCount` 恒为全部未合并数，`filteredCount` 为本次返回条数，`kindFilter` 回显过滤（无过滤为 null），`totalCount` 为全部提案记录数。`persisted` 是提案段（未合并 + 已合并/已拒绝归档）与磁盘一致的真值；`restoredPendingCount` / `restoredProposalIds` 是已保存后合并/拒绝但未落盘、重开将恢复为未合并的提案（此时 `persisted:false`，不得读作没有未合并提案）。",
        ),
        &[
            "proposals",
            "openCount",
            "filteredCount",
            "kindFilter",
            "totalCount",
            "activeProject",
            "persisted",
            "restoredPendingCount",
            "restoredProposalIds",
            "restoredProposalIdsTruncated",
            "omittedRestoredProposalIdCount",
            "mergeTool",
            "note",
        ],
        json!({
            "proposals": {"type": "array", "items": entry},
            "openCount": {"type": "integer"},
            "filteredCount": {"type": "integer"},
            "kindFilter": {"type": ["string", "null"]},
            "totalCount": {"type": "integer"},
            "activeProject": {"type": "boolean"},
            "persisted": {"type": "boolean"},
            "restoredPendingCount": {"type": "integer"},
            "restoredProposalIds": {"type": "array", "items": {"type": "string"}},
            "restoredProposalIdsTruncated": {"type": "boolean"},
            "omittedRestoredProposalIdCount": {"type": "integer"},
            "mergeTool": {"type": "string"},
            "note": {"type": "string"}
        }),
    ))
}

/// `yeban_freeze_track` 的成功响应 `data`（T-FIX-2020517）：提案回执形状，
/// 顶层 `proposalId` 与 `proposal.proposalId` 同值；`autoMerge:false` 时
/// `pendingMerge:true` 且工程未改，`autoMerge:true` 时另带 `autoMerged`
/// 与 `merge`。`commitModel` 区分两种。
fn freeze_track() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_freeze_track 成功响应的 data",
            "顶层 `proposalId` 是新建冻结提案的 id（与 `proposal.proposalId` 同值）；`pendingMerge:true` 表示提案未合并、工程未改，合并入口见 `nextStep`。`autoMerge:true` 时 `pendingMerge:false` 并带 `autoMerged:true` 与 `merge` 明细。",
        ),
        &[
            "proposalId",
            "proposal",
            "created",
            "pendingMerge",
            "projectUnchanged",
            "mergeTool",
            "warnings",
            "nextStep",
            "pendingProposals",
        ],
        json!({
            "proposalId": {"type": "string"},
            "proposal": proposal_summary_schema(),
            "created": {"type": "boolean", "const": true},
            "pendingMerge": {"type": "boolean"},
            "projectUnchanged": {"type": "boolean"},
            "mergeTool": {"type": "string"},
            "warnings": {"type": "array", "items": {"type": "object"}},
            "nextStep": {"type": "object"},
            "pendingProposals": {"type": "object"},
            "autoMerged": {"type": "boolean"},
            "merge": {"type": "object"}
        }),
    ))
}

/// s35：`yeban_edit_automation` 的 `data.target` —— 五个变体的载荷（此前是一处裸 `["object","null"]`）。
#[must_use]
fn automation_target_variants() -> Value {
    let id = || json!({"type": "string"});
    let index = || json!({"type": "integer"});
    json!({
        "TrackVolume": roster(&[("track_id", id())]),
        "TrackPan": roster(&[("track_id", id())]),
        "SendGain": roster(&[("track_id", id()), ("edge_id", id())]),
        "DeviceParam": roster(&[("track_id", id()), ("slot_index", index()), ("param_index", index())]),
        "Macro": roster(&[("track_id", id()), ("macro_index", index())]),
        "MidiCc": roster(&[("track_id", id()), ("controller", index())])
    })
}

/// s35：`AutomationReading::to_value` 的六键（拼装点唯一，六键**恒发**）。
#[must_use]
fn automation_reading_items() -> Value {
    roster(&[
        ("tick", json!({"type": "integer"})),
        ("automationValue", json!({"type": ["number", "null"]})),
        ("staticValue", json!({"type": "number"})),
        ("effectiveValue", json!({"type": "number"})),
        ("source", json!({"type": "string"})),
        ("readEnabled", json!({"type": "boolean"})),
    ])
}

/// s35：`yeban_edit_automation` 的 `data.written` 七键（此前是裸 `["object","null"]`；
#[must_use]
fn automation_written() -> Value {
    nullable_roster(&[
        ("pointId", json!({"type": "string"})),
        ("tick", json!({"type": "integer"})),
        ("value", json!({"type": "number"})),
        (
            "curve",
            json!({
                "type": "string",
                "enum": crate::domain::extension_pure::CURVE_NAMES.to_vec()
            }),
        ),
        ("existed", json!({"type": "boolean"})),
        ("oldValue", json!({"type": ["number", "null"]})),
        ("op", json!({"type": "string"})),
    ])
}

/// s35：`data.lane.domain` 的两键（此前是裸 `["object","null"]`）。
#[must_use]
fn automation_lane_domain() -> Value {
    nullable_roster(&[
        ("min", json!({"type": "number"})),
        ("max", json!({"type": "number"})),
    ])
}

/// `yeban_edit_automation` 的成功响应 `data`（**单形状**：键恒在、值可为 `null`）。
fn edit_automation() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_edit_automation 成功响应的 data",
            "只有一条成功形状, 但**多个键可取 `null`**: 键**始终在** (⛔ 不静默省略)。`readOnly:true` (没给 `point`) 时 `written` / `valuesAfter` / `projectDigestAfter` 都是 `null`; `residualReason:null` 配 `appliedInOfflineRender:false` = \"没有可求值点 / 读开关关闭\"。`dryRun` 预览与真做共用同一个拼装函数。`offlineRenderError` 只在离线导出本身失败时非 `null`。`resolvedParamName` 是 `DeviceParam` 目标的落点规范名, 其余目标恒 `null`。`origin.kind` 恒 `\"McpEdit\"` (MCP 直接编辑不创建提案)。`applied` / `commitCount` 预览与真做都带; 形状差异看 `written` (真做是对象、预览是 `null`)",
        ),
        &[
            "trackId",
            "target",
            "targetLabel",
            "laneKind",
            "resolvedParamName",
            "readOnly",
            "lane",
            "read",
            "written",
            "pointsTruncated",
            "writtenCount",
            "writtenPoints",
            "writtenPointsTotal",
            "writtenPointsOffset",
            "writtenPointsLimit",
            "writtenPointsReturned",
            "writtenPointsTruncated",
            "warnings",
            "valuesAfter",
            "appliedInOfflineRender",
            "residualReason",
            "offlineRenderError",
            "projectDigestBefore",
            "projectDigestAfter",
            "origin",
            "applied",
            "commitCount",
            "resolvedIds",
            "nextStep",
        ],
        json!({
            "trackId": {"type": "string"},
            "target": {
                "type": ["object", "null"],
                "properties": automation_target_variants()
            },
            "targetLabel": {"type": "string"},
            "laneKind": {"type": "string"},
            "resolvedParamName": {"type": ["string", "null"]},
            "resolvedIds": resolved_ids_schema(),
            "nextStep": nullable_next_step_schema(),
            "readOnly": {"type": "boolean"},
            "lane": {
                "type": "object",
                "required": ["exists", "readEnabled", "writeMode", "unit", "domain", "pointCount", "pointsTotal", "pointsOffset", "pointsLimit", "pointsReturned", "pointsTruncated", "points"],
                "properties": {
                    "exists": {"type": "boolean"},
                    "readEnabled": {"type": "boolean"},
                    "writeMode": {"type": ["string", "null"]},
                    "unit": {"type": "string"},
                    "domain": automation_lane_domain(),
                    "pointCount": {"type": "integer"},
                    "pointsTotal": {"type": "integer"},
                    "pointsOffset": {"type": "integer"},
                    "pointsLimit": {"type": "integer"},
                    "pointsReturned": {"type": "integer"},
                    "pointsTruncated": {"type": "boolean"},
                    "points": {"type": "array", "items": automation_point_items()}
                }
            },
            "read": {
                "type": "object",
                "required": ["ticks", "values", "entry"],
                "properties": {
                    "ticks": {"type": "array", "items": {"type": "integer"}},
                    "values": {"type": "array", "items": automation_reading_items()},
                    "entry": {"type": "string"}
                }
            },
            "written": automation_written(),
            "pointsTruncated": {"type": "boolean"},
            "writtenCount": {"type": "integer"},
            "writtenPointsTotal": {"type": "integer"},
            "writtenPointsOffset": {"type": "integer"},
            "writtenPointsLimit": {"type": "integer"},
            "writtenPointsReturned": {"type": "integer"},
            "writtenPointsTruncated": {"type": "boolean"},
            "writtenPoints": {"type": "array", "items": {"type": "object"}},
            "warnings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["code", "message"],
                    "properties": {
                        "code": {"type": "string"},
                        "severity": {"type": ["string", "null"]},
                        "blocking": {"type": "boolean"},
                        "message": {"type": "string"}
                    }
                }
            },
            "valuesAfter": {
                "type": ["array", "null"],
                "items": automation_reading_items()
            },
            "appliedInOfflineRender": {"type": "boolean"},
            "residualReason": {"type": ["string", "null"]},
            "offlineRenderError": {"type": ["string", "null"]},
            "projectDigestBefore": {"type": "string"},
            "projectDigestAfter": {"type": ["string", "null"]},
            "applied": {"type": "boolean"},
            "commitCount": {"type": "integer"},
            "origin": {
                "type": "object",
                "required": ["kind", "author", "note"],
                "properties": {
                    "kind": {"type": "string"},
                    "author": {"type": "string"},
                    "note": {"type": "string"}
                }
            }
        }),
    ))
}

/// `yeban_open_project` 的成功响应 `data`（两种成功形状：新打开 / 已打开）。
fn open_project() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_open_project 成功响应的 data",
            "`alreadyOpen:true` 是同一工程的幂等重开，此时不重建历史，也不返回 `created` / `historyCommits` / `embeddedPresets` / `seed` / `lockFile`。`missingAudioAssets[]` 非阻断：逐条披露 preflight 缺失的音频 CAS 资产、采样器/采样/IR，`asset` 给出哈希或绑定/样本键；`missingAudioAssetCount` 与 `missingAudioAssets[]`、`preflight.missing` 同口径计数。`sample` / `ephemeralSampleCopy` / `tempCopyCleanup` 只出现在 sample-only 临时副本分支。`warnings[]` 带出装载期说明（未知顶层/嵌套字段将被丢弃、标记顺序归一化等）以及每条 preflight 缺失，`code=projectLoadNote`；工程目录下发现原子落盘临时文件残留（先前进程在渲染/保存写盘窗口被杀的遗留）时另带 `code=orphanTempFile` 条目与顶层 `orphanTempFiles[]` 逐条读数，只披露不删除；旁挂 `<path>.bak` 损坏/不可读时另带 `code=corruptBackupDetected`（含 path/bytes/error）。`project` 是稀疏工程摘要。`dirty` 与 `pendingProposals{count,proposalIds,persisted,note}` 恒披露当前未保存状态与未合并提案（新打开为落盘真值，alreadyOpen 为会话当前真值），与 query/save 同口径。",
        ),
        &[
            "opened",
            "alreadyOpen",
            "path",
            "readOnly",
            "lockMode",
            "locked",
            "advisoryLock",
            "tookOverStaleLock",
            "lockWaitMs",
            "lockWaitSteps",
            "bytes",
            "format",
            "historyRestored",
            "assets",
            "missingAudioAssets",
            "missingAudioAssetCount",
            "projectDigest",
            "project",
            "dirty",
            "pendingProposals",
        ],
        json!({
            "opened": {"type": "boolean", "const": true},
            "alreadyOpen": {"type": "boolean"},
            "created": {"type": "boolean"},
            "path": {"type": "string"},
            "readOnly": {"type": "boolean"},
            "lockMode": {"type": "string"},
            "locked": {"type": "boolean"},
            "advisoryLock": {"type": "boolean"},
            "tookOverStaleLock": {"type": "boolean"},
            "lockWaitMs": {"type": "integer"},
            "lockWaitSteps": {"type": "integer"},
            "lockFile": {"type": "string"},
            "bytes": {"type": "integer"},
            "format": {"type": "string"},
            "historyRestored": {"type": "boolean"},
            "historyCommits": {"type": "integer"},
            "assets": {"type": "integer"},
            "embeddedPresets": {"type": "integer"},
            "missingAudioAssets": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["asset", "message"],
                    "properties": {
                        "asset": {"type": "string"},
                        "message": {"type": "string"}
                    }
                }
            },
            "missingAudioAssetCount": {"type": "integer"},
            "warnings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["code", "message"],
                    "properties": {
                        "code": {"type": "string", "enum": ["projectLoadNote", "orphanTempFile", "corruptBackupDetected"]},
                        "message": {"type": "string"},
                        "hint": {"type": "string"},
                        "path": {"type": "string"},
                        "bytes": {"type": "integer"},
                        "ageSecs": {"type": "integer"},
                        "removed": {"type": "boolean"}
                    }
                }
            },
            "orphanTempFiles": {"type": "array", "items": orphan_temp_items()},
            "projectDigest": {"type": "string"},
            "project": {"type": ["object", "null"]},
            "dirty": {"type": "boolean"},
            "pendingProposals": {"type": "object"},
            "seed": {"type": ["object", "null"]},
            "sample": {"type": "string"},
            "ephemeralSampleCopy": {"type": "boolean"},
            "tempCopyCleanup": {"type": "string"}
        }),
    ))
}

/// `yeban_save_project` 的成功响应 `data`（落盘 / 跳过落盘两条形状）。
fn save_project() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_save_project 成功响应的 data",
            "`saved:true` 表示新内容已经原子落盘；`saved:false, skipped:true` 表示内存与磁盘的文档/提案摘要一致，本次没有写盘（`force:true` 可强制；该分支另带人话 `reason`，但它是自由文本，不放进本 schema 的机器核对面）。`durabilityWarning` 是“已提交但目录项未确认持久化”的警告，`null` 表示完全落盘；有警告仍是 `saved:true`。保存前轮转备份会校验既有 `.bak`/`.bak.N` 是否为可读 `.yeban` 容器：损坏世代被丢弃且不晋升，回执 `warnings[]` 报 `corruptBackupDiscarded`（含 path/generation/bytes/error/action/discarded）。`missingSamples.items[]` 是本次内嵌样本的缺失清单（跳过落盘分支同样给出）。`pendingProposals[]` 只在不丢提案时出现。同 `idempotencyKey` 同参重放且当前 dirty/digest/磁盘字节与首次回执一致时回缓存回执并带 `replayed:true`；期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict`（披露 dirty 未写、零落盘），绝不回旧 `saved:true`。",
        ),
        &[
            "saved",
            "skipped",
            "path",
            "bytes",
            "format",
            "projectDigest",
            "embeddedPresets",
            "missingSamples",
            "durabilityWarning",
        ],
        json!({
            "saved": {"type": "boolean"},
            "skipped": {"type": "boolean"},
            "replayed": {"type": "boolean", "const": true},
            "atomic": {"type": "boolean"},
            "format": {"type": "string"},
            "path": {"type": "string"},
            "bytes": {"type": "integer"},
            "assets": {"type": "integer"},
            "historyCommits": {"type": "integer"},
            "projectDigest": {"type": "string"},
            "forced": {"type": "boolean"},
            "embeddedPresets": {
                "type": "object",
                "required": ["count", "bytes", "includedUserPresets"],
                "properties": {
                    "count": {"type": "integer"},
                    "bytes": {"type": "integer"},
                    "includedUserPresets": {"type": "boolean"}
                }
            },
            "missingSamples": {
                "type": "object",
                "required": ["count", "items"],
                "properties": {
                    "count": {"type": "integer"},
                    "items": {
                        "type": "array",
                        "items": missing_sample_items()
                    }
                }
            },
            "durabilityWarning": {"type": ["string", "null"]},
            "pendingProposals": {"type": "array", "items": {"type": "object"}},
            "saveAs": {"type": "boolean"},
            "readOnly": {"type": "boolean"},
            "retiredTempCopyRemoved": {"type": "boolean"},
            "retiredTempCopyCleanupError": {"type": "string"}
        }),
    ))
}

/// `yeban_close_project` 的成功响应 `data`。
fn close_project() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_close_project 成功响应的 data",
            "关闭成功即 `closed:true`。`releasedLock` 表示本次确实释放了独占写锁（只读工程为 `false`）；`releasedLockFile` 给出锁文件路径或 `null`。sample-only 临时副本分支额外给 `ephemeralSampleCopy` / `tempCopyRemoved` / `tempCopyCleanupError`。`dirty` 是关闭前的未保存状态，`pendingProposals{count,proposalIds,persisted,note}` 是关闭前的未合并提案真值。`saveFirst:false` 恒带 `discardedPendingCount` / `discardedProposalIds` / `preservedPendingCount`（已落盘、重开恢复）/ `restoredPendingCount` / `restoredProposalIds`（保存后合并/拒绝未落盘、重开会重新出现，此时 `pendingProposals.persisted:false`）；关闭脏工程另带 `discardedUnsavedEdits:true` 与按实际丢弃内容措辞的 `warning`，⛔ 不静默丢弃；关闭时 saveFirst 触发保存轮转若丢弃损坏备份，回执同样带 `warnings[code=corruptBackupDiscarded]`。",
        ),
        &[
            "closed",
            "path",
            "saveFirst",
            "saved",
            "releasedLock",
            "releasedLockFile",
            "commitCount",
            "historyReleased",
            "dirty",
            "pendingProposals",
        ],
        json!({
            "closed": {"type": "boolean", "const": true},
            "path": {"type": "string"},
            "saveFirst": {"type": "boolean"},
            "saved": {"type": "boolean"},
            "releasedLock": {"type": "boolean"},
            "releasedLockFile": {"type": ["string", "null"]},
            "commitCount": {"type": "integer"},
            "historyReleased": {"type": "boolean"},
            "ephemeralSampleCopy": {"type": "boolean"},
            "tempCopyRemoved": {"type": "boolean"},
            "tempCopyCleanupError": {"type": "string"},
            "discardedUnsavedEdits": {"type": "boolean"},
            "warning": {"type": "string"},
            "dirty": {"type": "boolean"},
            "pendingProposals": {"type": "object"},
            "discardedPendingCount": {"type": "integer"},
            "discardedProposalIds": {"type": "array", "items": {"type": "string"}},
            "discardedProposalIdsTruncated": {"type": "boolean"},
            "preservedPendingCount": {"type": "integer"},
            "restoredPendingCount": {"type": "integer"},
            "restoredProposalIds": {"type": "array", "items": {"type": "string"}},
            "restoredProposalIdsTruncated": {"type": "boolean"},
            "omittedRestoredProposalIdCount": {"type": "integer"}
        }),
    ))
}

/// `yeban_query_project` 的成功响应 `data`（只读）。
fn query_project() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_query_project 成功响应的 data",
            "`project` 是稀疏工程视图（`fields` 为空时给顶层摘要，`clip_pool` 只给摘要（音频片段摘要含 `gainDb`/`stretchRatio`/`pitchShiftCents`/`reverse`/`pan`/`sendDb` 回读））；`entities[]` 是分页后的实体索引；`page` 给出 `limit` / `offset` / `total` / `returned` / `hasMore` / `limitClamped`。`historyCommits` 是工程提交历史条数。`pendingProposals` 恒披露未合并提案（count=0 时稀疏与显式 `fields=[\"pendingProposals\"]` 查询同键集的 count=0 块，不缺席；未显式请求时 ids 截到 8、显式请求时截到 32，`limit` 如实等于本次实际列上限（稀疏 8 / 显式 32，不是 64 条未合并上限），截断以 `proposalIdsTruncated`/`omittedProposalIdCount` 明示；与主分支冲突的未合并提案以 `conflictCount`/`conflictProposalIds` 披露，ids 同 cap 截断以 `conflictProposalIdsTruncated`/`omittedConflictProposalIdCount` 明示，count=0 时亦恒给 0/空数组）。已保存后合并/拒绝但未落盘的提案以 `restoredPendingCount`/`restoredProposalIds` 披露且 `persisted:false`（重开将恢复为未合并），不得读作没有未合并提案。",
        ),
        &[
            "project",
            "entities",
            "page",
            "historyCommits",
            "dirty",
            "activePath",
            "pendingProposals",
        ],
        json!({
            "dirty": {"type": "boolean"},
            "activePath": {"type": ["string", "null"]},
            "pendingProposals": {
                "type": "object",
                "description": "未合并提案披露：恒出现，count=0 时为同键集的 count=0 块（稀疏与显式查询一致）；主分支内容未被提案改变",
                "required": ["count", "limit", "proposalIds", "proposalIdsTruncated", "omittedProposalIdCount", "conflictCount", "conflictProposalIds", "conflictProposalIdsTruncated", "omittedConflictProposalIdCount", "restoredPendingCount", "restoredProposalIds", "restoredProposalIdsTruncated", "omittedRestoredProposalIdCount", "persisted", "mainBranchContentChangedBySave", "note"],
                "properties": {
                    "count": {"type": "integer"},
                    "limit": {"type": "integer"},
                    "proposalIds": {"type": "array", "items": {"type": "string"}},
                    "proposalIdsTruncated": {"type": "boolean"},
                    "omittedProposalIdCount": {"type": "integer"},
                    "conflictCount": {"type": "integer"},
                    "conflictProposalIds": {"type": "array", "items": {"type": "string"}},
                    "conflictProposalIdsTruncated": {"type": "boolean"},
                    "omittedConflictProposalIdCount": {"type": "integer"},
                    "restoredPendingCount": {"type": "integer"},
                    "restoredProposalIds": {"type": "array", "items": {"type": "string"}},
                    "restoredProposalIdsTruncated": {"type": "boolean"},
                    "omittedRestoredProposalIdCount": {"type": "integer"},
                    "persisted": {"type": "boolean"},
                    "mainBranchContentChangedBySave": {"type": "boolean"},
                    "note": {"type": "string"}
                }
            },
            "project": {"type": "object"},
            "entities": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["kind", "id", "name"],
                    "properties": {
                        "kind": {"type": "string", "enum": ["track", "section", "scene", "clip"]},
                        "id": {"type": "string"},
                        "name": {"type": "string"},
                        "trackKind": {"type": "string"}
                    }
                }
            },
            "page": {
                "type": "object",
                "required": ["limit", "offset", "total", "returned", "hasMore", "limitClamped"],
                "properties": {
                    "limit": {"type": "integer"},
                    "offset": {"type": "integer"},
                    "total": {"type": "integer"},
                    "returned": {"type": "integer"},
                    "hasMore": {"type": "boolean"},
                    "limitClamped": {"type": "boolean"}
                }
            },
            "notesPage": {
                "type": "object",
                "required": ["total", "offset", "returned", "hasMore", "compact", "omitNoteIds"],
                "properties": {
                    "total": {"type": "integer"},
                    "offset": {"type": "integer"},
                    "limit": {"type": ["integer", "null"]},
                    "returned": {"type": "integer"},
                    "hasMore": {"type": "boolean"},
                    "compact": {"type": "boolean"},
                    "omitNoteIds": {"type": "boolean"},
                    "nextNoteAfterId": {"type": ["string", "null"]},
                    "notesWithOmittedFields": {"type": "integer"},
                    "omittedOptionalFields": {"type": "object"},
                    "omittedOptionalFieldsHint": {"type": "string"}
                }
            },
            "clipsPage": {
                "type": "object",
                "required": ["total", "offset", "returned", "hasMore"],
                "properties": {
                    "total": {"type": "integer"},
                    "offset": {"type": "integer"},
                    "limit": {"type": ["integer", "null"]},
                    "returned": {"type": "integer"},
                    "hasMore": {"type": "boolean"},
                    "nextClipAfterId": {"type": ["string", "null"]}
                }
            },
            "snapshotRevision": {"type": "integer"},
            "historyCommits": {"type": "integer"}
        }),
    ))
}

/// `yeban_query_engine_state` 的成功响应 `data`（只读）。
fn query_engine_state() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_query_engine_state 成功响应的 data",
            "三份状态各有唯一来源 (`stateSources` 逐条给出, 只在全量快照里出现)。全量 (无 `since` 非 `transportOnly`): `track` 只在给了 `trackId` 时是对象, 缺省是 `null`; `sends` 同样只在点名音轨时出现。瘦身 delta (有效 `since`): 只有走带子集 `session` + `engine.readingsRevision` + `readingsStream` (+ 点名音轨时的 `track`/`sends`) + `delta`/`unchanged`/`stateRevision`, 无变化时 `unchanged:true`。`transportOnly`: 只有走带子集 + 修订号。未来/过期 `since`: 全量快照 + `agedOut`/`futureCursor`/`cursorReset`/`hint`。`session.undoCursor` = 可撤销步数 = 已应用的 op 数 (与 `yeban_undo` 响应的 `before.undoable` 同一个数；`session.timecode` = 走带位置按工程拍号网格格式化的顶栏时间码，`session.branch` = 活跃分支真名（无分支时 `null` + `branchPresent: false`）)",
        ),
        &["session", "engine", "dirty", "activePath"],
        json!({
            "dirty": {"type": "boolean"},
            "activePath": {"type": ["string", "null"]},
            "pendingProposals": {
                "type": "object",
                "description": "未合并提案披露（与 query/export/save 同口径）：仅当 count > 0 时出现（含 delta/transportOnly 瘦身形态），无未合并提案时缺席；主分支状态未被提案改变",
                "required": ["count", "proposalIds", "proposalIdsTruncated", "persisted", "note"],
                "properties": {
                    "count": {"type": "integer"},
                    "limit": {"type": "integer"},
                    "proposalIds": {"type": "array", "items": {"type": "string"}},
                    "proposalIdsTruncated": {"type": "boolean"},
                    "omittedProposalIdCount": {"type": "integer"},
                    "persisted": {"type": "boolean"},
                    "mainBranchContentChangedBySave": {"type": "boolean"},
                    "note": {"type": "string"}
                }
            },
            "session": {
                "type": "object",
                "required": [
                    "playheadTicks", "isPlaying", "transportState", "ticksPerBeat",
                    "playheadBar", "playheadBarOffsetTicks", "undoCursor", "timecode"
                ],
                "properties": {
                    "playheadTicks": {"type": "integer"},
                    "isPlaying": {"type": "boolean"},
                    "transportState": {"type": "string"},
                    "ticksPerBeat": {"type": "integer"},
                    "playheadBar": {"type": ["integer", "null"]},
                    "playheadBarOffsetTicks": {"type": ["integer", "null"]},
                    "taskCount": {"type": "integer"},
                    "pluginPids": {"type": "array", "items": {"type": "integer"}},
                    "openWindowCount": {"type": "integer"},
                    "undoCursor": {
                        "type": "integer",
                        "description": "撤销游标位置 = 从根算起**已应用**的 op 数 = 现在还能撤销的步数（与 `yeban_undo` 的 `before.undoable` 同一个数；`#177` 之前是'已撤销步数'，两个读数会差一个数）"
                    },
                    "timecode": {"type": "string"},
                    "branch": {"type": ["string", "null"]},
                    "branchPresent": {"type": "boolean"},
                    "historyOps": {"type": "integer"},
                    "historyEstimatedBytes": {"type": "integer"},
                    "historyMaxCommits": {"type": "integer"},
                    "historyPrunedTotal": {"type": "integer"}
                }
            },
            "engine": {
                "type": "object",
                "required": ["mirrorPresent", "readingsRevision"],
                "properties": {
                    "sampleRate": {"type": "integer"},
                    "sampleRateSource": {"type": "string"},
                    "bufferFrames": {"type": ["integer", "null"]},
                    "bufferSource": {"type": "string"},
                    "mirrorPresent": {"type": "boolean"},
                    "integratedLufs": {"type": ["number", "null"]},
                    "momentaryLufs": {"type": ["number", "null"]},
                    "shortTermLufs": {"type": ["number", "null"]},
                    "loudnessRangeLu": {"type": ["number", "null"]},
                    "truePeakDbtp": {"type": ["number", "null"]},
                    "sceneLaunchesApplied": {
                        "type": ["integer", "null"],
                        "description": "引擎累计**真的生效**过的量化场景启动次数（宿主心跳注入；`null` = 这一代引擎拿不到该读数）。`yeban_launch_scene` 的 `queued:true` 之后用它确认到点生效。"
                    },
                    "sceneLaunchesAppliedSource": {"type": "string"},
                    "pdcChainCompensationMax": {"type": ["integer", "null"]},
                    "pdcCompensatedNodes": {"type": ["integer", "null"]},
                    "pdcEdgeCompensationMax": {"type": ["integer", "null"]},
                    "pdcUnarmedNodes": {
                        "type": ["integer", "null"],
                        "description": "节点补偿池槽位用尽而未能武装的节点数（累计，正常恒为 0；null = 宿主未注入）"
                    },
                    "pdcClampedFrames": {
                        "type": ["integer", "null"],
                        "description": "节点补偿被延迟线容量钳掉的帧数（累计，正常恒为 0）"
                    },
                    "pdcEdgeUnarmedEdges": {
                        "type": ["integer", "null"],
                        "description": "逐边补偿池槽位用尽而未能武装的边数（累计，正常恒为 0）"
                    },
                    "pdcEdgeClampedFrames": {
                        "type": ["integer", "null"],
                        "description": "逐边补偿被延迟线容量钳掉的帧数（累计，正常恒为 0）"
                    },
                    "lanePdcUnarmedGroups": {
                        "type": ["integer", "null"],
                        "description": "逐件（lane）PDC 池槽位用尽而未能武装的组数（含余量源；累计，正常恒为 0）"
                    },
                    "lanePdcClampedFrames": {
                        "type": ["integer", "null"],
                        "description": "逐件（lane）PDC 被单槽容量钳掉的补齐帧数（累计，正常恒为 0）"
                    },
                    "limiterGainReductions": {"type": ["integer", "null"]},
                    "limiterMaxReductionDb": {"type": ["number", "null"]},
                    "insertGainReductions": {"type": ["integer", "null"]},
                    "insertMaxReductionDb": {"type": ["number", "null"]},
                    "insertCurrentReductionDb": {"type": ["number", "null"]},
                    "nextStep": {
                        "type": ["object", "null"],
                        "description": "mirrorPresent=false（无头会话）时给出离线 analytic 路径：调 yeban_render_master 后在回执 dynamicsMeters 读每轨 insert 最大/平均增益衰减、loudness 读积分响度与真峰值；有 mirror 时为 null",
                        "properties": {
                            "tool": {"type": "string"},
                            "hint": {"type": "string"},
                            "readings": {"type": "array", "items": {"type": "string"}}
                        }
                    },
                    "pdcSource": {"type": "string"},
                    "mirrorSampleRate": {"type": ["integer", "null"]},
                    "sampleRateMatchesMirror": {"type": ["boolean", "null"]},
                    "readingsRevision": {"type": "integer"}
                }
            },
            "track": query_track(),
            "sends": {"type": "array", "items": send_edge_items()},
            "stateSources": state_sources()
        }),
    ))
}

/// `data.rms` —— RMS 实测与 `targetRmsDb` 判定（恒发）。
#[must_use]
fn rms_roster() -> Value {
    roster(&[
        ("targetRmsDb", json!({"type": ["number", "null"]})),
        ("measuredRmsDbfs", json!({"type": ["number", "null"]})),
        ("achievedRmsDbfs", json!({"type": ["number", "null"]})),
        ("appliedGainDb", json!({"type": "number"})),
        ("gainBound", json!({"type": "string"})),
        ("peakCeilingDbfs", json!({"type": "number"})),
        ("toleranceDb", json!({"type": "number"})),
        ("channels", json!({"type": "integer"})),
        ("lossyAttenuationDb", json!({"type": ["number", "null"]})),
        ("basis", json!({"type": "string"})),
    ])
}

/// `yeban_render_master` 的成功响应 `data`（全部是**实测**数字）。
fn render_master() -> Value {
    let mut schema = finish(
        envelope(
            "yeban_render_master 成功响应的 data",
            "全部字段都是实测值。`peak.before|after` 是归一化前后的浮点母带样本峰值 (⛔ 不是文件峰值); 文件削波读数是顶层 `clippedSamples`, 样本间过冲是顶层 `truePeakDbtp`; 无法测量时是 `null`。`warnings[]` 非阻断：削波一条 `code:\"exportClipping\"` (含 `suggestedTrimDb` / `loudestSource` / `hint`)；可闻轨上资产索引有、CAS 池无字节的片段在渲染前以 `IO_ERROR` / `reason:\"missingAudioAssetsBlocked\"` 拒绝（逐片段含 `hash` / `trackId` / `clipId` / `placementId` / `originalPath`），不写部分母带；可闻静音源一条 `code:\"silentSources\"`; 被渲染跳过的侧链边一条 `code:\"sidechainEdgeSkipped\"` (`edges[]` 逐条含 `edge`/`source`/`dest`/`reason` 稳定线名, 报告不改胜者规则), 否则空数组；不自动改增益。`sources[].peak` / `.peakDbfs` 是逐源峰值 (源节点输出, ⛔ 不含插入链与路由边增益)。顶层 `midiSource` 明说 MIDI 音源是引擎 `SynthEngine`; 带 SFZ 采样器的轨见 `sources[].sampler`。侧链三读数: `sidechainEdgesSummedAsOrdinaryAudio` 恒为 `0` / `sidechainEdgesInRoutingGraph` / `sidechainEdgesDeclaredWithoutKeyInput`。逐件链两读数: `laneChainsDeclared` / `laneChainsUnapplied`。`contributions:true` 时额外出现 `contributions[]` 与 `contributionsBasis`; 给 `startTick`/`endTick` 时额外出现 `renderRange` (统计与 `targetLufs` 只算区间)。`automation` 是逐泳道读数",
        ),
        &["rendered", "request"],
        json!({
            "rendered": {"type": "boolean"},
            "batch": {"type": "boolean"},
            "ok": {"type": "boolean"},
            "partial": {"type": "boolean"},
            "batchSummary": {
                "type": "object",
                "required": ["requested", "succeeded", "failed", "ok", "totalBytes", "totalDurationMs"],
                "properties": {
                    "requested": {"type": "integer"},
                    "succeeded": {"type": "integer"},
                    "failed": {"type": "integer"},
                    "ok": {"type": "boolean"},
                    "totalBytes": {"type": "integer"},
                    "totalDurationMs": {"type": "number"}
                }
            },
            "outputs": {"type": "array", "items": {"type": "object"}},
            "failedIndexes": {"type": "array", "items": {"type": "integer"}},
            "reason": {"type": "string"},
            "request": render_request_roster(),
            "path": {"type": "string"},
            "format": {"type": "string"},
            "container": {"type": "string"},
            "sampleRate": {"type": "integer"},
            "channels": {"type": "integer"},
            "bitDepth": {"type": "integer"},
            "frames": {"type": "integer"},
            "durationSeconds": {"type": "number"},
            "blocks": {"type": "integer"},
            "blockSize": {"type": "integer"},
            "bytes": {"type": "integer"},
            "headerBytes": {"type": "integer"},
            "payloadBytes": {"type": "integer"},
            "sha256": {"type": "string"},
            "masterDigest": {"type": "string"},
            "longestPathFrames": {"type": "integer"},
            "latencySource": {"type": "string"},
            "nodeCount": {"type": "integer"},
            "sourceNodes": {"type": "array", "items": {"type": "string"}},
            "sources": {"type": "array", "items": source_items()},
            "probability": probability_roster(),
            "ratchet": ratchet_roster(),
            "audio": audio_roster(),
            "peak": peak_roster(),
            "clippedSamples": {"type": "integer"},
            "truePeakDbtp": {"type": ["number", "null"]},
            "headroomDb": {"type": ["number", "null"]},
            "warnings": {"type": "array", "items": render_warning_items()},
            "orphanTempFiles": {"type": "array", "items": orphan_temp_items()},
            "normalize": normalize_roster(),
            "loudness": loudness_roster(),
            "atomic": {"type": "boolean"},
            "strategy": {"type": "string"},
            "dither": {"type": "string"},
            "bwf": bwf_roster(),
            "unsupported": {"type": "array", "items": {"type": "string"}},
            "unsupportedCounts": {"type": "object"},
            "projectDigest": {"type": "string"},
            "renderedAtUnixMs": {"type": "integer"},
            "dynamicsMeters": {
                "type": "array",
                "description": "每轨动态 insert 的增益衰减摘要（恒带，空数组 = 无动态读数并带 dynamicsMetersNote 说明；最多展开 64 条，超出计入 dynamicsMetersOmitted）。每条含 devices[] 逐 insert 身份（有界 16 台）与各族最大/平均衰减 dB：maxReductionDb/meanReductionDb 为通道条压缩，limiter/gate/deesser/multiband 同名族字段；平均衰减为逐帧衰减的平均（线性增益均值换算 dB，门/多段为逐帧 dB 均值），无计入帧时为 null",
                "items": {"type": "object"}
            },
            "dynamicsMetersOmitted": {"type": "integer"},
            "dynamicsMetersNote": {"type": "string"}
        }),
    );
    if let Value::Object(map) = &mut schema
        && let Some(Value::Object(properties)) = map.get_mut("properties")
    {
        properties.insert("latency".to_owned(), json!({ "type": "object" }));
        properties.insert("rms".to_owned(), rms_roster());
        properties.insert(
            "summary".to_owned(),
            json!({
                "type": "object",
                "properties": {
                    "clippedSamples": {"type": "integer"},
                    "truePeakDbtp": {"type": ["number", "null"]},
                    "headroomDb": {"type": ["number", "null"]},
                    "warnings": {"type": "array", "items": {"type": "string"}},
                },
                "required": ["clippedSamples", "truePeakDbtp", "headroomDb", "warnings"],
            }),
        );
        properties.insert("midiSource".to_owned(), midi_source_roster());
        properties.insert("emptySources".to_owned(), empty_sources_roster());
        properties.insert("automation".to_owned(), automation_roster());
        properties.insert(
            "sidechainEdgesSummedAsOrdinaryAudio".to_owned(),
            json!({"type": "integer"}),
        );
        properties.insert(
            "sidechainEdgesInRoutingGraph".to_owned(),
            json!({"type": "integer"}),
        );
        properties.insert(
            "sidechainEdgesDeclaredWithoutKeyInput".to_owned(),
            json!({"type": "integer"}),
        );
        properties.insert("laneChainsDeclared".to_owned(), json!({"type": "integer"}));
        properties.insert("laneChainsUnapplied".to_owned(), json!({"type": "integer"}));
        properties.insert(
            "contributions".to_owned(),
            json!({"type": "array", "items": contribution_items()}),
        );
        properties.insert(
            "contributionsBasis".to_owned(),
            contributions_basis_roster(),
        );
        properties.insert("renderRange".to_owned(), render_range_roster());
        properties.insert("preRoll".to_owned(), pre_roll_roster());
    }
    with_commit_model(schema)
}

/// `yeban_undo` 的成功响应 `data`。
fn undo() -> Value {
    steps_receipt(
        "undone",
        "yeban_undo",
        "`before` / `after` 是模型读数（与界面同源）。`cursorPersisted` 恒为 `false`：\
         撤销游标是**会话运行态**，不进 `project.json` / `history.dag`（MODEL-ISO-001）。",
    )
}

/// `yeban_redo` 的成功响应 `data`（与 [`undo`] **共用构造器**）。
fn redo() -> Value {
    steps_receipt(
        "redone",
        "yeban_redo",
        "键集与 `yeban_undo` 逐字镜像, 只有第一个键名是 `redone`。`undoneTotal` 在重做回执里也叫 `undoneTotal` (schema 照抄真实键名, ⛔ 顺手改名)。`cursorPersisted` 恒为 `false` (游标是会话运行态)",
    )
}

/// 撤销/重做回执里 `warnings[]` 的逐条形状：当撤销/重做涉及仍 `open` 或
/// `rejected` 提案的基准提交时，响亮说明提案不在撤销栈中并给出身份。
fn undo_proposal_warning_items() -> Value {
    json!({
        "type": "object",
        "required": [
            "code",
            "kind",
            "proposalId",
            "branch",
            "status",
            "title",
            "baseCommit",
            "headCommit",
            "opKinds",
            "message",
            "hint"
        ],
        "properties": {
            "code": {"type": "string", "const": "proposalNotInUndoStack"},
            "kind": {"type": "string"},
            "proposalId": {"type": "string"},
            "branch": {"type": "string"},
            "status": {"type": "string", "enum": ["open", "rejected"]},
            "title": {"type": "string"},
            "baseCommit": {"type": "string"},
            "headCommit": {"type": "string"},
            "opKinds": {"type": "array", "items": {"type": "string"}},
            "message": {"type": "string"},
            "hint": {"type": "string"}
        },
        "additionalProperties": true
    })
}

/// 撤销 / 重做的**同一份**回执形状：只有"这次到底做没做"那个键名随动词变。
fn steps_receipt(verb_key: &str, tool_name: &str, description: &str) -> Value {
    let mut properties = json!({
        "requestedSteps": {"type": "integer"},
        "steps": {"type": "integer"},
        "clamped": {"type": "boolean"},
        "undoneTotal": {"type": "integer"},
        "opKinds": {"type": "array", "items": {"type": "string"}},
        "branch": {"type": "string"},
        "projectDigest": {"type": "string"},
        "cursorPersisted": {"type": "boolean", "const": false},
        "before": undo_display_schema(),
        "after": undo_display_schema(),
        "warnings": {"type": "array", "items": undo_proposal_warning_items()}
    });
    properties
        .as_object_mut()
        .expect("字面量必须是对象")
        .insert(verb_key.to_owned(), json!({"type": "boolean"}));
    let required: Vec<&str> = vec![
        verb_key,
        "requestedSteps",
        "steps",
        "undoneTotal",
        "opKinds",
        "branch",
        "projectDigest",
        "cursorPersisted",
        "before",
        "after",
    ];
    with_commit_model(finish(
        envelope(&format!("{tool_name} 成功响应的 data"), description),
        &required,
        properties,
    ))
}

/// §8.2 的 8 频段定义（Hz，[低端，高端），与设计稿 §4.1 的表逐字一致）。
pub const BAND_DEFINITIONS_HZ: [[u32; 2]; 8] = [
    [20, 90],
    [90, 250],
    [250, 500],
    [500, 1000],
    [1000, 2000],
    [2000, 5000],
    [5000, 10000],
    [10000, 20000],
];

/// `get_song_overview` 成功响应的 `data`（设计稿 §8.2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SongOverview {
    /// 契约版本（§8.2 示例：`"1.2"`；1.1 起加 `repetition`；1.2 起加 `frequency_clash`）。
    pub schema_version: String,
    /// 快照所属**工程身份**（`YebanProjectV1::id` 的 26 字符规范文本，T-FIX-525）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// 歌曲元数据。
    pub song_meta: SongMeta,
    /// 8 频段定义（Hz），与 [`BAND_DEFINITIONS_HZ`] 逐值相等。
    pub band_definitions_hz: [[u32; 2]; 8],
    /// 结构摘要（高潮小节、动态范围、自动异常诊断）。
    pub structural_summary: StructuralSummary,
    /// 段内自相似度摘要（schema 1.1：最相似小节对、机械指数与成段重复）。
    pub repetition: RepetitionSummary,
    /// 分轨频率打架摘要（schema 1.2：逐拍逐频段最响两轨的打架清单，按小节聚合）。
    pub frequency_clash: FrequencyClashSummary,
    /// 工程状态补充摘要（拍号、场景、循环区间、淡入淡出/时长覆盖、旁通设备、非 0dB 片段增益、自动化计数）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_state: Option<ProjectStateSummary>,
    /// 小节级列式数组（`resolution: "bar"` 时一小节一行；`"beat"` 时一拍一行，
    pub bar_series: Vec<BarRow>,
}

/// 工程状态补充摘要（解决 `get_song_overview` / `compare_song_snapshots` 盲区）。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectStateSummary {
    /// 场景数。
    pub scene_count: usize,
    /// 走带循环区间起点（tick，未设则为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_start_tick: Option<u64>,
    /// 走带循环区间终点（tick，未设则为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_end_tick: Option<u64>,
    /// 走带循环开关保存态（T-FIX-2020705；与区间一起披露，不再只有隐藏区间）。
    #[serde(default)]
    pub cycle_enabled: bool,
    /// 配置了淡入或淡出的片段摆放数。
    pub placement_fade_count: usize,
    /// 显式覆盖时长的片段摆放数。
    pub placement_duration_override_count: usize,
    /// 处于旁通状态的设备数。
    pub bypassed_device_count: usize,
    /// 片段增益非 0 dB 的片段摆放数。
    pub clip_gain_non_unity_count: usize,
    /// 自动化泳道总数。
    pub automation_lane_count: usize,
    /// 自动化控制点总数。
    pub automation_point_count: usize,
}

/// `repetition`（设计稿 §8.2 追加，schema 1.1）：段内自相似度摘要。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepetitionSummary {
    /// 相似度最高的前 5 对小节（降序；间隔 ≥ 4 小节）。
    pub best_matches: Vec<BestMatch>,
    /// 机械指数（0–1，全精度）：最佳非邻匹配 ≥ 0.95 的小节占比。
    pub mechanical_index: f64,
    /// 成段重复（连续 ≥ 4 小节、逐小节匹配到前面某段）。
    pub repeated_passages: Vec<RepeatedPassage>,
}

/// `repetition.best_matches[]` 的一条。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BestMatch {
    /// 较早的小节（1 起）。
    pub bar_a: u64,
    /// 较晚的小节（1 起；`bar_b - bar_a >= 4`）。
    pub bar_b: u64,
    /// 余弦相似度（0–1，全精度）。
    pub similarity: f64,
}

/// `repetition.repeated_passages[]` 的一条。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepeatedPassage {
    /// 重复段的小节区间 `[起, 止]`（含端点）。
    pub bars: [u64; 2],
    /// 匹配到的源段区间 `[起, 止]`（含端点；与 `bars` 同长）。
    pub source_bars: [u64; 2],
    /// 该段逐小节相似度的均值（0–1，全精度）。
    pub mean_similarity: f64,
}

/// `frequency_clash`（设计稿 §8.2 追加，schema 1.2；Wang 2026-11-11 13:17 定：
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrequencyClashSummary {
    /// 重叠组总数（截断前）。
    pub total_groups: u64,
    /// 全曲总体重叠度（全部参评重叠度的均值，0–1，全精度；无参评时 0.0）。
    pub overall_overlap: f64,
    /// 每小节总体重叠度（只含至少一处参评的小节，按小节升序）。
    pub bar_overlaps: Vec<BarOverlap>,
    /// 按重叠度降序的前 20 条。
    pub entries: Vec<FrequencyClashEntry>,
}

/// `frequency_clash.bar_overlaps[]` 的一条。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BarOverlap {
    /// 小节号（1 起）。
    pub bar: u64,
    /// 该小节全部参评重叠度的均值（0–1，全精度）。
    pub overlap: f64,
    /// 该小节全部参评重叠度的最大值（0–1，全精度）。
    pub max_overlap: f64,
}

/// `frequency_clash.entries[]` 的一条。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrequencyClashEntry {
    /// 小节号（1 起）。
    pub bar: u64,
    /// 频段下标（0–7，Sub → Air；Hz 区间见 `band_definitions_hz`）。
    pub band: u8,
    /// 最响的轨（该组重叠度最大那拍的胜者）。
    pub track_a: ClashTrackRef,
    /// 次响的轨（与 `track_a` 同拍同频段参评）。
    pub track_b: ClashTrackRef,
    /// 该组各拍重叠度的最大值（0–1，全精度；1 = 两轨等能）。
    pub overlap: f64,
    /// 该组各拍重叠度的均值（0–1，全精度）。
    pub mean_overlap: f64,
    /// 两轨在该组重叠度最大那拍的频段能量差距（dB，全精度；只作参考，
    pub gap_db: f64,
    /// 严重度分档（由 `overlap` 划：> 0.5 `"severe"`、0.25–0.5 `"moderate"`、
    pub severity: String,
    /// 该小节里这对轨在该频段参评的拍数。
    pub beats: u64,
}

/// `frequency_clash.entries[]` 里的一条轨引用。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClashTrackRef {
    /// 轨 id（`EntityId` 的规范字符串）。
    pub track_id: String,
    /// 轨名。
    pub track_name: String,
}

/// `song_meta`（设计稿 §8.2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SongMeta {
    /// 总小节数。
    pub total_bars: u64,
    /// 全曲时长（秒，全精度）。
    pub duration_sec: f64,
    /// 基准速度（BPM，全精度，与工程 `bpm` 逐位相等）。
    pub base_bpm: f64,
    /// 调号（如 `"D minor"`）。
    pub key_signature: String,
    /// 拍号（如 `"4/4"`；旧快照缺省为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_signature: Option<String>,
    /// 曲风档（Phase 2：`default` / `orchestral` / `electronic`，设计稿 §3.6；
    pub profile: String,
}

/// `structural_summary`（设计稿 §8.2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuralSummary {
    /// 张力最高的小节号（`bar_series` 里 `tension` 最大那一行）。
    pub climax_bar: u64,
    /// 该小节的张力（全精度）。
    pub climax_tension: f64,
    /// 全曲动态范围（`max(lufs_short) - min(lufs_short)`，单位 LU，全精度）。
    pub dynamic_range_lu: f64,
    /// 自动异常诊断摘要（`provider` 侧已算好的条目，handler 只做映射，
    pub detected_anomalies: Vec<DetectedAnomaly>,
}

/// `detected_anomalies[]` 的一条（设计稿 §8.2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetectedAnomaly {
    /// 异常覆盖的小节区间 `[起, 止]`（含端点）。
    pub bars: [u64; 2],
    /// 异常类型（如 `"low_mid_buildup"` / `"compression_squash"`）。
    #[serde(rename = "type")]
    pub anomaly_type: String,
    /// 人话描述（须含可复算的数字，如频段超量 `+5.2 dB`、力度涨幅与 LUFS 变化）。
    pub description: String,
}

/// `bar_series[]` 的一行（设计稿 §8.2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BarRow {
    /// 小节号（1 起）。
    pub bar: u64,
    /// 该拍在小节内的序号（`resolution: "beat"` 时才有，1 起；`"bar"` 时缺席）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beat: Option<u64>,
    /// 该行起始的物理秒数（全精度）。
    pub time_sec: f64,
    /// 段落标签（如 `"Intro"`；无标记时为空串）。
    pub section: String,
    /// 综合情绪张力指数（设计稿 §3.2，全精度）。
    pub tension: f64,
    /// 效价色相（冷负 / 暖正，全精度）。
    pub valence_hue: f64,
    /// 短时响度（BS.1770 Short-Term，单位 LUFS，全精度）。
    pub lufs_short: f64,
    /// 瞬时响度峰值（Momentary 最大值，单位 LUFS，全精度）。
    pub lufs_momentary_max: f64,
    /// 谱面合成力度（归一化，全精度）。
    pub score_dyn: f64,
    /// 期望带下沿（Phase 2，设计稿 §3.5）：该小节所属段落有期望等级时为带下沿，
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_lo: Option<f64>,
    /// 期望带上沿（Phase 2）：有期望等级时为带上沿，无等级时缺席。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_hi: Option<f64>,
    /// 实际张力相对期望带的偏离量（Phase 2）：带内或无等级时为 0.0，
    pub target_deviation: f64,
    /// 旋律和声组每拍触发数（全精度）。
    pub density_pitched_onsets_per_beat: f64,
    /// 旋律和声组发声占空比（全精度）。
    pub density_pitched_duty: f64,
    /// 打击组每拍触发数（全精度）。
    pub density_perc_onsets_per_beat: f64,
    /// 8 频段倾斜补偿后能量（设计稿 §4.3，`+4.5 dB/oct`，单位 dB，全精度）。
    pub bands_tilted_db: [f64; 8],
}

/// `compare_song_snapshots` 成功响应的 `data`（设计稿 §8.3，Phase 2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SongOverviewDiff {
    /// Diff 自身的契约版本（恒等于两版快照的 `schema_version`，本轮为 `"1.1"`）。
    pub schema_version: String,
    /// 快照 A（修改前）的元数据原样回传（`song_meta`）。
    pub snapshot_a: SongMeta,
    /// 快照 B（当前版）的元数据原样回传（`song_meta`）。
    pub snapshot_b: SongMeta,
    /// 元数据里**变了的**字段（只含变化项；两版元数据逐位相同则为空对象）。
    pub meta_changes: MetaChanges,
    /// 汇总读数（比了几小节、变了几小节、最大差值）。
    pub summary: DiffSummary,
    /// 两版都有的小节的逐小节差值（按小节号升序；拍级快照按 `(bar, beat)` 升序）。
    pub bar_diffs: Vec<BarDiff>,
    /// 只在 B 里的小节号（新增小节；升序）。
    pub bars_added: Vec<u64>,
    /// 只在 A 里的小节号（删除小节；升序）。
    pub bars_removed: Vec<u64>,
    /// 只在 B 里的异常条目（新增异常；按 `(bars, type)` 排序）。
    pub anomalies_added: Vec<DetectedAnomaly>,
    /// 只在 A 里的异常条目（消失异常；按 `(bars, type)` 排序）。
    pub anomalies_removed: Vec<DetectedAnomaly>,
    /// 两版都有的异常条目（未变；按 `(bars, type)` 排序）。
    pub anomalies_unchanged: Vec<DetectedAnomaly>,
    /// 自相似度摘要的变化（机械指数差值 + 最相似小节对 / 成段重复的增减）。
    pub repetition_changes: RepetitionChanges,
    /// 结构摘要的变化（高潮小节移动 + 高潮张力 / 动态范围差值）。
    pub structural_changes: StructuralChanges,
    /// 工程状态补充摘要变化（两版均含 `project_state` 且不同时出现）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_state_change: Option<Change<Option<ProjectStateSummary>>>,
}

/// `from` → `to` 的一对值（元数据与高潮小节的变化项共用）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Change<T> {
    /// 修改前的值。
    pub from: T,
    /// 修改后的值。
    pub to: T,
}

/// `SongOverviewDiff.meta_changes`：元数据里变了的字段（只含变化项）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MetaChanges {
    /// 总小节数变了（改谱增删小节时出现）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bars: Option<Change<u64>>,
    /// 总时长变了（秒，全精度）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_sec: Option<Change<f64>>,
    /// 基准速度变了（BPM，全精度，与工程 `bpm` 逐位相等）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_bpm: Option<Change<f64>>,
    /// 调号变了。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_signature: Option<Change<String>>,
    /// 拍号变了。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_signature: Option<Change<Option<String>>>,
    /// 曲风档变了。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Change<String>>,
}

/// `SongOverviewDiff.summary`：汇总读数。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DiffSummary {
    /// 两版都有的行数（可比小节数；拍级快照为可比拍数）。
    pub bars_compared: u64,
    /// 只在 B 里的行数。
    pub bars_added: u64,
    /// 只在 A 里的行数。
    pub bars_removed: u64,
    /// 可比行里 `changed` 为真的行数。
    pub bars_changed: u64,
    /// 可比行里张力差值的最大绝对值（全精度；无可比行时为 0.0）。
    pub max_abs_tension_delta: f64,
    /// 可比行里短时 LUFS 差值的最大绝对值（全精度，单位 LU；无可比行时为 0.0）。
    pub max_abs_lufs_delta: f64,
    /// 可比行里 8 频段能量差值的最大绝对值（全精度，单位 dB；无可比行时为 0.0）。
    pub max_abs_band_delta_db: f64,
}

/// `SongOverviewDiff.bar_diffs[]` 的一行：两版都有的某一小节（拍级时为某一拍）的差值。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BarDiff {
    /// 小节号（1 起）。
    pub bar: u64,
    /// 该拍在小节内的序号（拍级快照时才有；小节级快照缺席）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beat: Option<u64>,
    /// B 里该行的段落标签（当前版）。
    pub section: String,
    /// A 里该行的段落标签（段落改名时才有）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_from: Option<String>,
    /// 综合情绪张力差值（B − A，全精度）。
    pub tension_delta: f64,
    /// 效价色相差值（B − A，全精度）。
    pub valence_hue_delta: f64,
    /// 短时响度差值（B − A，全精度，单位 LUFS）。
    pub lufs_short_delta: f64,
    /// 瞬时响度峰值差值（B − A，全精度，单位 LUFS）。
    pub lufs_momentary_max_delta: f64,
    /// 谱面合成力度差值（B − A，全精度）。
    pub score_dyn_delta: f64,
    /// 期望带下沿差值（B − A，全精度；两版任一缺失时缺席）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_lo_delta: Option<f64>,
    /// 期望带下沿在 A / B 两侧是否存在（`[A, B]`）。`envelope_lo_delta=None`
    pub envelope_lo_present: [bool; 2],
    /// 期望带上沿差值（B − A，全精度；两版任一缺失时缺席）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_hi_delta: Option<f64>,
    /// 期望带上沿在 A / B 两侧是否存在（`[A, B]`）；与 `envelope_hi_delta`
    pub envelope_hi_present: [bool; 2],
    /// 期望带偏离量差值（B − A，全精度）。
    pub target_deviation_delta: f64,
    /// 旋律和声组每拍触发数差值（B − A，全精度）。
    pub density_pitched_onsets_per_beat_delta: f64,
    /// 旋律和声组发声占空比差值（B − A，全精度）。
    pub density_pitched_duty_delta: f64,
    /// 打击组每拍触发数差值（B − A，全精度）。
    pub density_perc_onsets_per_beat_delta: f64,
    /// 8 频段倾斜补偿后能量差值（B − A，顺序 Sub → Air，全精度，单位 dB）。
    pub bands_tilted_db_delta: [f64; 8],
    /// 本行是否变了：任一差值取整后非 0、段落改名，或期望带存在性变化。
    pub changed: bool,
}

/// `SongOverviewDiff.repetition_changes`：自相似度摘要的变化。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RepetitionChanges {
    /// 机械指数差值（B − A，全精度）。
    pub mechanical_index_delta: f64,
    /// 只在 B 里的最相似小节对（按 `(bar_a, bar_b)` 排序）。
    pub best_matches_added: Vec<BestMatch>,
    /// 只在 A 里的最相似小节对（按 `(bar_a, bar_b)` 排序）。
    pub best_matches_removed: Vec<BestMatch>,
    /// 两版都有的最相似小节对（未变；按 `(bar_a, bar_b)` 排序）。
    pub best_matches_unchanged: Vec<BestMatch>,
    /// 只在 B 里的成段重复（按 `(bars, source_bars)` 排序）。
    pub repeated_passages_added: Vec<RepeatedPassage>,
    /// 只在 A 里的成段重复（按 `(bars, source_bars)` 排序）。
    pub repeated_passages_removed: Vec<RepeatedPassage>,
    /// 两版都有的成段重复（未变；按 `(bars, source_bars)` 排序）。
    pub repeated_passages_unchanged: Vec<RepeatedPassage>,
}

/// `SongOverviewDiff.structural_changes`：结构摘要的变化。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StructuralChanges {
    /// 高潮小节移动了（只在移动时出现）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub climax_bar: Option<Change<u64>>,
    /// 高潮张力差值（B − A，全精度）。
    pub climax_tension_delta: f64,
    /// 动态范围差值（B − A，全精度，单位 LU）。
    pub dynamic_range_lu_delta: f64,
}

#[cfg(test)]
mod tests {
    use super::{declared_fields, for_tool};

    /// T-FIX-2016263（裁决 3315）F-05：close_project 的 outputSchema 须声明实际发出的
    /// `historyReleased`（无条件发出，进 required 与 properties）。
    #[test]
    fn close_project_schema_declares_history_released() {
        let schema = for_tool("yeban_close_project").expect("close_project schema must exist");
        assert!(
            declared_fields(&schema).contains(&"historyReleased".to_string()),
            "F-05: close_project schema must declare historyReleased"
        );
        assert_eq!(schema["properties"]["historyReleased"]["type"], "boolean");
        let required = schema["required"]
            .as_array()
            .expect("schema must have required");
        assert!(
            required
                .iter()
                .any(|v| v.as_str() == Some("historyReleased")),
            "F-05: close_project schema must require historyReleased (always emitted)"
        );
    }

    /// T-FIX-2016915：`nextStep` schema 说明须与恢复实现一致——未合并
    /// 提案随工程保存落盘、重开恢复；修前称只在内存、结束会话即丢失。
    #[test]
    fn next_step_schema_matches_proposal_restore_2016915() {
        let schema = super::next_step_schema();
        let text = format!(
            "{} {}",
            schema["description"].as_str().unwrap_or_default(),
            schema["properties"]["action"]["description"]
                .as_str()
                .unwrap_or_default()
        );
        assert!(
            text.contains("未合并提案随工程保存落盘") && text.contains("重开"),
            "nextStep schema must state save persists and reopen restores: {text}"
        );
        assert!(
            !text.contains("只在内存里") && !text.contains("结束会话即丢失"),
            "nextStep schema must not claim proposals live only in memory: {text}"
        );
    }

    /// T-FIX-2016263（裁决 3315）F-05：undo/redo 的 outputSchema 须声明实际发出的
    /// `clamped`（仅 steps != outcome.steps 时发出，进 properties、不进 required）。
    #[test]
    fn undo_redo_schema_declares_clamped() {
        for name in ["yeban_undo", "yeban_redo"] {
            let schema = for_tool(name).unwrap_or_else(|| panic!("{name} schema must exist"));
            assert!(
                declared_fields(&schema).contains(&"clamped".to_string()),
                "F-05: {name} schema must declare clamped"
            );
            assert_eq!(schema["properties"]["clamped"]["type"], "boolean");
            let required = schema["required"]
                .as_array()
                .expect("schema must have required");
            assert!(
                !required.iter().any(|v| v.as_str() == Some("clamped")),
                "F-05: {name} schema must not require clamped (conditional)"
            );
        }
    }
}
