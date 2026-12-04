//! 成功响应的 **`data` 形状**（`tools/list` 的 `outputSchema`）[#176，`#174` 坑⑥]。
//!
//! ## 为什么需要它
//!
//! `#174` 的外部 agent 试跑实测：**21 个工具全无 `outputSchema`** ⇒
//! `data.proposal.proposalId` / `appliedOps` / `peak.before|after` /
//! `sends[].gainDb` / `inserts[].unrecognisedParams` / `undoable` 这些字段
//! **只能靠试**。声明一份 schema 不能让 agent 少调一次工具，但能让它**读到**
//! "这次成功调用会返回什么形状"。
//!
//! ## 这个键描述的是**哪一层**
//!
//! MCP 的 `outputSchema` 约定上描述"工具的结构化输出"。本 crate 的工具响应是
//! `ToolResponse` 信封（`{"status":"success","data":{…}}`，见 [`crate::tools::ToolResponse`]），
//! 因此这里声明的对象是**成功响应的 `data`**（不是信封、也不是错误响应）。
//! 这条口径**不是**口头的：每份 schema 都带 `"x-yeban-validates": "result.data"`，
//! 判据 `tests/props_176.rs` 用它决定校验哪一层。
//!
//! ## 字段名与类型**从真实响应抽**，不是理想形状
//!
//! 每份 schema 的字段逐个来自实现里的响应拼装点，判据用**真实 `tools/call` 响应**
//! 反校（[`validate`] 核 `required` ＋ 顶层 `type` ＋ 已声明字段的类型 ＋ `const` ＋ `enum`；
//! [`validate_complete`] 额外核"声明的每个字段名都出现"）。覆盖面就是 [`COVERED_TOOLS`]
//! 那一份清单（⛔ 别在别处抄它的长度）。
//!
//! 一个已知的**两种成功形状**：`yeban_merge_proposal` 在"这份提案已经合并过"
//! 时返回一条**更短**的记录（只有 `merged` / `alreadyMerged` / `appliedOps` /
//! `persisted` / `nextStep` / `proposal`，没有 `commit` / `baseCommitMoved` / `projectDigest`）。
//! 因此那份 schema 的 `required` 只列**两种形状都有**的字段，并在 `description`
//! 里逐字说明缺的是哪几个 —— 写成"理想形状"会让幂等合并的那次响应**违反自己的 schema**。
//!
//! 同一条"两种形状"的口径**不适用于** `data.merge`（s33 现读）：那三个提案类工具的
//! `merge` 槽里装的是 `apply_merge` 对**本次调用刚创建、状态恒为 `Open`** 那条提案的输出，
//! 幂等臂在那条路径上不可达 ⇒ 那一槽的九键**全为恒发**。两份 schema 共用同一份
//! `properties`（[`merge_shape_properties`]），差别只在 `required` 与 `commitModel`
//! （派发器只注入**外层** `data`）。
//!
//! 第二种**按参数分支**的形状（`ADR-0020`）：`yeban_render_master` 的
//! `contributions` 缺省 `false` ⇒ 响应里**没有** `contributions` / `contributionsBasis`；
//! 打开时才出现。这两键同样只进 `properties`、不进 `required`，而
//! [`validate_complete`] 的"全字段"反校必须用 `contributions: true` 的那次响应
//! （`tests/props_176.rs` 与 `tests/render_master.rs` 各有一处）。
//! ⛔ 缺省形状用 [`validate`]（它只核 `required` 与已出现字段的类型）。
//!
//! `ADR-0032`（缺口 `G17`）：**凡 [`COVERED_TOOLS`] 列出的 schema 都声明 `commitModel`** —— 它是每条
//! 成功回执都存在的自述键，由 [`with_commit_model`] 在 `finish` 之外**统一**挂上
//! （`properties` + `required` 一起）。真实响应同样由 `apply_inner` 统一注入，
//! 因此"声明的"与"发的"仍是同一件事，⛔ 不是理想形状。
//!
//! ## 校验器做的事（并**被真的跑**）
//!
//! 1. 顶层 `type`（必须是 object）；
//! 2. `required` 里的每个名字都在这一层的数据里；
//! 3. 已声明且出现的字段，其 `type` 与声明一致（`integer` 与 `number` 分开；
//!    `["number","null"]` 这类联合类型按"任一匹配"处理）；
//! 4. 已声明且出现的字段，其 `const` 与取值**逐值相等**；
//! 5. 已声明且出现的字段，其 `enum` 含该取值；
//! 6. **逐层递归**（s29 起）：对象字段再核一遍 2–5，数组的每个元素按 `items` 再核一遍，
//!    路径带下标（`$.warnings[0].code`）。
//!
//! 第 4、5 条是 `MCP-TOOL-005` 的 edit_automation／redo／reject_proposal 批**补上**的：在此之前 `const` 与 `enum` **只声明不核对**，
//! 于是 `edit_notes` 那份把 `pendingMerge` 写成 `const true` 的 schema 与它自己 `autoMerge: true`
//! 的真实响应（该键为 `false`）**互相矛盾却全绿**。反面判据 `the_validator_can_go_red_and_the_schema_is_not_idealised`
//! 现在把这两类矛盾都钉成"能变红"。
//!
//! 第 6 条是 **s28 第二片**补的，病根与上一条同型且更大：校验器原来**只在顶层跑一次**，
//! 于是 `warnings` 里声明的 `items.code.enum` 从不核对 ⇒ 名册可以随便改而全绿（台账 §22.16）。
//! "声明了但从不核对"的键就是装饰，装饰越多越容易把矛盾藏进 CI 的绿灯里。
//!
//! 它**仍不是**通用 JSON Schema 实现：不处理 `$ref` / `oneOf` / `minimum` / `additionalProperties` /
//! `format`；本模块的 schema 只用上述**六种**关键字（`type` / `required` / `const` / `enum` /
//! `properties` / `items`），而这六种**全部真的核对**，好让"声明的"与"可执行的"是同一件事。

use serde_json::{Map, Value, json};

/// 这些 schema 校验的层级（`ToolResponse` 信封里的 `data`）。
pub const VALIDATES: &str = "result.data";

/// 已经声明 `outputSchema` 的主力工具（`#176` 的五工具面 ＋ 提案类三工具 ＋
/// [MCP-TOOL-005] 扩展票再补 `reject_proposal` / `redo` / `edit_automation`，见台账）。
///
/// 顺序不是契约：前十个沿用 `#176`/`MCP-TOOL-005` 的登记顺序，T-FIX-1873 的四个
/// 首屏工具列在末尾。判据只要求这份清单与真实广播面**双向一致**（每个列出的工具
/// 都有 schema；每个有 schema 的工具都在清单里），不按源码出现顺序排序。
///
/// 这是**唯一**一份覆盖面清单：模块文档、判据与 `commitModel` 的说明都引用它，
/// ⛔ 不在别处再抄一遍数量（"工具数手抄值会陈旧"这条教训在本仓库两周内被证明过两次）。
pub const COVERED_TOOLS: [&str; 14] = [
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
];

/// 按工具名取成功响应的 `data` schema；未声明时为 `None`。
///
/// `None` 是**诚实的缺省**：没写 schema 的工具**不广播** `outputSchema` 键，
/// 而不是广播一个空对象让客户端以为"没有字段"。
#[must_use]
pub fn for_tool(name: &str) -> Option<Value> {
    match name {
        "yeban_propose_section" => Some(propose_section()),
        "yeban_edit_notes" => Some(edit_notes()),
        "yeban_set_macro" => Some(set_macro()),
        "yeban_render_master" => Some(render_master()),
        "yeban_merge_proposal" => Some(merge_proposal()),
        "yeban_reject_proposal" => Some(reject_proposal()),
        "yeban_undo" => Some(undo()),
        "yeban_redo" => Some(redo()),
        "yeban_edit_automation" => Some(edit_automation()),
        "yeban_query_engine_state" => Some(query_engine_state()),
        "yeban_open_project" => Some(open_project()),
        "yeban_save_project" => Some(save_project()),
        "yeban_close_project" => Some(close_project()),
        "yeban_query_project" => Some(query_project()),
        _ => None,
    }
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
///
/// # Errors
///
/// 上述任一条不成立。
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
///
/// 本函数于 s29 之前**只在顶层跑一次**（`properties` 的每个值只过 [`check_declared`]，只看类型）。
/// 那时的病根与 `const`/`enum` 那一条同型：`warnings` 声明了 `items`，而 `items` 里的
/// `code.enum` **从不核对** ⇒ 广播出去的形状与真实响应互相矛盾却全绿（台账 §22.16）。
/// 现在声明面与可执行面重新变成同一件事：本模块用到的关键字 = `type` / `required` / `const` /
/// `enum` / `properties` / `items`，**这六个全部真的核对**。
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
/// 再按取值的形状递归进 `properties`（对象）或 `items`（数组）。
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
///
/// 为什么与 [`validate`] 分开：JSON Schema 的 `properties` 语义是"声明了但可以缺席"，
/// 而本判据要的是更强的一句话 —— "这份 schema 是从真实响应抽出来的，不是凭想象写的"。
/// 两种成功形状的工具（见模块文档）只用 [`validate`]。
///
/// # Errors
///
/// [`validate`] 的任何失败，或某个已声明字段没有出现。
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
///
/// 后两者于 `MCP-TOOL-005` 的 edit_automation／redo／reject_proposal 批**才真的核对**。病根是实测过的：`edit_notes`
/// 曾把 `pendingMerge` 写成 `const true`，而校验器只核 `type` ⇒ 那份 schema 与
/// `autoMerge: true` 的真实响应**互相矛盾却全绿**（"声明了但从不核对"的键就是
/// 装饰，装饰越多越容易把矛盾藏进 CI 的绿灯里）。
/// 现在 `const` 与 `enum` 都按**逐值相等**处理（`serde_json::Value` 的 `PartialEq`）。
/// 声明面仍然刻意小：本模块只用 `type` / `required` / `const` / `enum` / `properties` / `items`
/// 这六种关键字，而**这六种全部真的核对**（前四种在 [`check_declared`]，后两种在
/// [`check_object_fields`] / [`check_declared_field`]，s29 起），
/// 所以"声明的"与"可执行的"是同一件事（`$ref` / `oneOf` / `minimum` 一律不用）。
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
///
/// 取值⛔ 不在这里手抄：直接引用 [`crate::domain::COMMIT_MODEL_VALUES`]。写死四条
/// 就会有"schema 说四条、实现发五条"的两份清单，而那正是本票要治的病。
fn commit_model_schema() -> Value {
    json!({
        "type": "string",
        "enum": crate::domain::COMMIT_MODEL_VALUES.to_vec(),
        "description": "本次调用的**提交模型** (`ADR-0032`)：`proposal` = 工程头没动，需再调 `yeban_merge_proposal` 才落盘；`proposalAutoMerged` = 同次调用已合并；`direct` = 当场生效，无下一步；`none` = 本次无提交（提交数读 `commitDelta`/`committed`）。"
    })
}

/// 给一份 schema 补上 `commitModel`（`required` 与 `properties` **一起**补）。
///
/// 做成"在 `finish` 外面包一层"、而不是往每份字面量里各加一个键，有两个实测理由：
///
/// 1. `render_master` 的 `json!` 字面量早已贴着 `serde_json` 宏的递归上限
///    （见 [`render_master`] 里 `midiSource` 的来历），再往字面量里加一个键就编不过；
/// 2. 这个键在实现里只有**一个**来源（`domain::commit_model_of` → `apply_inner` 的注入），
///    每份 schema 里它是同一句话 ⇒ 逐处手抄等于把本票要治的"易错"搬进生产代码。
///
/// 覆盖面 = [`COVERED_TOOLS`] 列出的那些工具。**没有**被列出的工具（含 `list_proposals`
/// 等）的响应同样带这个键（注入点在
/// 唯一出口上），只是**尚未**声明 `outputSchema` —— 把声明面扩大到注册表里的**每一个**工具
/// 不是本票的范围（`list_proposals` 与 `launch_scene` 另有"必须不广播"的判据钉着）。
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

/// 提案记录的**摘要**形状（[`crate::domain::proposal::Proposal::summary`]）。
fn proposal_summary_schema() -> Value {
    json!({
        "type": "object",
        "required": [
            "proposalId", "branch", "kind", "title", "description", "status", "baseCommit",
            "headCommit", "mergeCommit", "createdAt", "resolvedAt", "resolution", "opCount",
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
            "resolvedAt": {"type": ["integer", "null"]},
            "resolution": {"type": ["string", "null"]},
            "opCount": {"type": "integer"},
            "opKinds": {"type": "array", "items": {"type": "string"}}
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
/// `history*` 四键是可选附加读数（T-FIX-2002225）：旧消费者只读八个必填键，不受影响。
/// `branchPresent`（T-FIX-2005299）：无分支时 `branch` 为 `null`。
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
/// `schemas/mcp-tools.schema.json` 的 `definitions.WarningCode.enum`（机械对账 =
/// `scripts/guards/check_warning_codes.py`：实现侧构造点与该名册必须**集合相等**）；
/// 这里的子集由**调用链现读**得来（台账 §22.16）：`proposal_warnings`（`domain/mod.rs`，=
/// `effect_param_warnings` ＋ `device_on_silent_track_warnings` ＋
/// `ignored_strip_devices_warnings` ＋ `instrument_param_warnings` ＋
/// `containment_overlap_no_crossfade_warnings` ＋ `same_name_clip_warnings`）的唯一调用点是 `propose_draft`，而 `propose_draft`
/// 的读数经 `apply_propose` 拼装点同时喂给 `propose_section` / `edit_notes` /
/// `set_macro` ⇒ 这三个工具的 `warnings[].code` 只会发这六枚（T-FIX-647：
/// `ignoredStripDevices` 由提案侧与母带侧**共用** —— 同一判定、同一形状，母带那枚
/// 登记不变；`sampler_binding_warnings` 同批也挂进 `warnings[]`，但它用的是 `kind`
/// 不是 `code`，⛔ 不进这个名册）。
/// 名册里不广播的 SFZ 四枚（`sfzSamplesUnreadable` / `sfzCcGatedSilence` /
/// `sfzSampleBudgetTruncated` / `sfzParserWarning`）⛔ 不在任何子集里
/// —— 它们只出自 `yeban_load_sfz` 的响应构造器（`domain/sfz.rs` 的 `samples_warning` /
/// `budget_truncation_warning` / `cc_gate_warning`，经 `all_warnings` 装配），
/// 而 `for_tool` 对扩展工具返回 `None`（不广播 outputSchema，常驻判据
/// `a_missing_schema_is_none_not_an_empty_object` 就在钉这条）⇒ 它们由契约名册兜住，⛔ 不许为凑等式造假 schema。
const PROPOSAL_WARNING_CODES: [&str; 6] = [
    // T-FIX-2002200 / T-FIX-2005392：包含式重叠被规划器故意跳过 XF 时回执点名
    // "无 XF + duck"；随 `proposal_warnings` 一起广播，⛔ 不可漏登记。
    "containmentOverlapNoCrossfade",
    "deviceOnSilentTrack",
    "ignoredStripDevices",
    "sameNameClipExists",
    "unrecognisedEffectParam",
    // T-FIX-746：乐器设备（鼓机）里引擎不认的键位/旋钮名。
    "unrecognisedInstrumentParam",
];

/// `data.warnings[].code` 的逐工具子集（母带）。八条来源 `clipping_warning` +
/// `missing_audio_assets_warning` + `silent_sources_warning` + `ignored_strip_devices_warning` +
/// `incomplete_drum_note_map_warning` + `unrouted_tracks_warning` +
/// `master_fader_warning` + `normalize_true_peak_unverified_warning` 只在
/// `domain/render.rs` 的同一处 `warnings` 装配里链起来（全库现读：这七个函数
/// 各只有一个调用点，都在那一条 `let warnings =` 上）⇒ 只有 `yeban_render_master`
/// 发这八枚（台账 §22.16 的现读；`incompleteDrumNoteMap` 为 P2-3 补登记、
/// `unroutedTracks` 为未入路由图告警补登记，`masterFaderAboveUnity` 为
/// 第五份报告 A-4 补登记，`missingAudioAssets` 为 T-FIX-367 补登记，
/// 与契约 enum 同属新警告码注册链）。
const RENDER_WARNING_CODES: [&str; 9] = [
    "exportClipping",
    "exportTruePeak",
    "ignoredStripDevices",
    "incompleteDrumNoteMap",
    "masterFaderAboveUnity",
    "missingAudioAssets",
    "normalizeTruePeakUnverified",
    "silentSources",
    "unroutedTracks",
];

/// 通道条遮挡预警的 `nextStep` 形状（T-FIX-2005124）：`yeban_edit_notes` 的
/// setParam 修正。`arguments` 缺席 = 没有可执行的修正（来源无法确定，见
/// `action` / `reason`）；`targets[]` 逐条点名来源设备。内层 `ops` 不再往下钉
/// （op 形状的名册在 `op_schema::ops_items`，⛔ 不在这里抄第二份）。
#[must_use]
fn strip_next_step_schema() -> Value {
    json!({
        "type": "object",
        "required": ["tool", "action"],
        "properties": {
            "tool": {"type": "string"},
            "action": {"type": "string"},
            "reason": {"type": "string"},
            "arguments": {"type": "object"},
            "targets": {"type": "array", "items": {"type": "object"}}
        }
    })
}

/// 提案族 `warnings[]` 的**逐条形状** —— 三个工具共用一份，因为它们的读数来自同一拼装点
/// （⛔ 不是三份手抄：`edit_notes` 原本内联了这一份，只是 `code` 没带名册）。
///
/// `required` 只放 `code` + `hint`：**四条**构造点都带这两个键，其余键随 code 变化
/// （未识别参数四键 / 静音轨六键 / 通道条遮挡四键 / 同名片段五键）⇒ 取**并集**逐个声明类型，但 ⛔ 不声明 `additionalProperties: false`
/// （那会把另一条形如实地判成违规）。并集里每个键的取值都是**非空具体值**（`DeviceDefinition.name: String`、
/// `recognised_names(): Vec<&'static str>`、`TrackPlayableSurvey.sounding_placements: usize`）⇒ 类型可以放心核。
/// 通道条遮挡那条的 `devices[]` 只声明到"对象数组"这一层（元素内键与母带那条同形，
/// 见 `domain::render::ignored_strip_devices_warning` —— 元素键逐字取自拼装点，
/// 但本 schema 与母带 schema 一样只核到 `code` + `hint` 的并集层，不再往下钉）。
/// 通道条遮挡那条的 `nextStep`（T-FIX-2005124）只声明到对象这一层（`tool` + `action`
/// 必带；`arguments` / `targets` / `reason` 随可定位与否变化），同样不再往下钉。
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
            "paramName": {"type": "string"},
            "knownParams": {"type": "array", "items": {"type": "string"}},
            "trackId": {"type": "string"},
            "track": {"type": "string"},
            "deviceId": {"type": "string"},
            "placements": {"type": "integer"},
            "soundingPlacements": {"type": "integer"},
            "notes": {"type": "integer"},
            "triggeringNotes": {"type": "integer"},
            "severity": {"type": "string"},
            "blocking": {"type": "boolean"},
            "count": {"type": "integer"},
            "devices": {"type": "array", "items": {"type": "object"}},
            "nextStep": strip_next_step_schema(),
            "hint": {"type": "string"}
        }
    })
}

/// 缺样本条目的形状（T-FIX-48 后续）：保存侧 `missingSamples.items[]` 与提案侧
/// `samplerWarnings[]` **共用同一份**（两边都产自 `embed_samples::MissingSample`，
/// 字段与 `reason` 词表同源 ⇒ 写成一份，⛔ 不各抄一遍）。
#[must_use]
fn missing_sample_items() -> Value {
    json!({
        "type": "object",
        "required": ["trackId", "binding", "sample", "reason", "detail"],
        "properties": {
            "trackId": {"type": "string"},
            "binding": {"type": "string"},
            // `None` = 缺的是 SFZ 定义文件本身；有值 = 具体 `sample=` 原串。
            "sample": {"type": ["string", "null"]},
            "reason": {"type": "string"},
            "detail": {"type": "string"}
        },
        "additionalProperties": false
    })
}

/// 母带 `warnings[]` 的逐条形状：⛔ 只声明 `code` + `hint` 这两条**每条来源都有**的键。
/// 其余键的差别不是"没想到"，是**未证**：`clipping_warning` 的 `truePeakDbtp` / `headroomDb`
/// 走 `json_f32(Option<f32>)`，缺读数时是 `null`（顶层那两条正是这么声明的），
/// 而 `silentSources` 一条都不带它们 ⇒ 按并集声明会把真实响应**自己拒掉**。
/// 假广播比弱广播更糟，所以这里宁可弱。
/// 唯一的例外是通道条遮挡那条的 `nextStep`（T-FIX-2005124）：它是**可选**键，
/// 只有 `ignoredStripDevices` 这一条带，其余七条一律不带 ⇒ 声明它不会把别条拒掉，
/// 反而让这条的修正形状真的被广播核对。
#[must_use]
fn render_warning_items() -> Value {
    json!({
        "type": "object",
        "required": ["code", "hint"],
        "properties": {
            "code": {"type": "string", "enum": RENDER_WARNING_CODES.to_vec()},
            "nextStep": strip_next_step_schema(),
            "hint": {"type": "string"}
        }
    })
}

/// s30：把一份**逐键名册**装成对象 schema —— ⛔ 不要用一个大 `json!` 字面量写名册。
///
/// 这条不是风格，是实测换来的（run `41236805286`，2026-11-01）：`sources[]` 那份
/// "15 键 **含**内层 `sampler` 22 键"的字面量直接
/// `error: recursion limit reached while expanding $crate::json_internal!`（⇒ `checks`／
/// `rust (yeban-mcp)`／`ui-mcp`／`macos`／`windows`／`e2e` 六腿同一处编译错误，判据一条没跑）。
/// 本文件 `#251`/`#268` 那条"单独插入"的理由是同一个机制，而我当时**低估**了它：
/// 以为"拆成独立函数"就够了 —— 不够，递归深度是按**字面量内部的条目数**推进的，
/// 与它在哪个函数里无关。逐键装入后递归深度与键数⛔ 无关（每个键各自一份小字面量）。
///
/// `required` 由 `properties` 的键**同源生成** ⇒ 不会再出现"声明了却漏进 required"的两份清单。
#[must_use]
fn roster_typed(types: &[&str], entries: &[(&str, Value)]) -> Value {
    let mut required = Vec::with_capacity(entries.len());
    let mut properties = Map::new();
    for (name, schema) in entries {
        required.push(Value::from(*name));
        properties.insert((*name).to_owned(), (*schema).clone());
    }
    // `type` 单值时写成字符串（与其余 schema 同形），多值才写成数组。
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
/// ⭐ T-FIX-563：名字/序号解析的回显（`resolvedIds`）—— 恒为对象。
///
/// 生产者是 `domain::apply_propose` / `AutomationEdit::data()`：没有走名字/序号的
/// 调用为空对象 `{}`；走了名字/序号时含解析出的键（`trackId` / `clipId` / `sectionId`，
/// 值为规范 ULID 字符串）。键集开放（调用方走了哪种引用就回显哪种），因此
/// `additionalProperties` 只钉值的类型、不钉键集。
#[must_use]
fn resolved_ids_schema() -> Value {
    json!({
        "type": "object",
        "description": "本次调用经名字/序号解析出的身份回显（T-FIX-563）：没有走名字/序号的调用为空对象；走了名字/序号时含解析出的键，值为规范 ULID 字符串",
        "additionalProperties": {"type": "string"}
    })
}

/// ⭐ T-FIX-563：成功回执的下一步建议（`nextStep`）—— 恒为对象。
///
/// 两条分支（与 `pendingMerge` 的状态一致）：提案待合并 ⇒ 合并工具 + `proposalId`；
/// 改动已落 main ⇒ 建议的 render 下一步。只建议，不自动执行额外副作用。
/// `proposalId` 只在待合并分支出现，因此不进 `required`。
#[must_use]
fn next_step_schema() -> Value {
    json!({
        "type": "object",
        "description": "下一步建议（T-FIX-563）：提案待合并时给合并工具与 `proposalId`；改动已落 main 时给建议的 render 下一步。只建议，不自动执行额外副作用",
        "required": ["tool"],
        "properties": {
            "tool": {"type": "string"},
            "proposalId": {"type": "string"}
        },
        "additionalProperties": false
    })
}

/// ⭐ T-FIX-563：`yeban_edit_automation` 的 `nextStep`（可空变体）。
///
/// 该工具的纪律是"键始终在" ⇒ 只读调用也带该键，值为 `null`（没有改动，无需下一步）；
/// 写成功时为对象（与 [`next_step_schema`] 同形）。`type` 取 `["object", "null"]`，
/// 其余与 [`next_step_schema`] 逐字相同。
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
/// 拼装点唯一（`domain/automation.rs` 里 `lane.insert("points", …)` 那段 `json!`，四键**恒发**）。
/// `value` 声明成 `["number","null"]` 是诚实话而非保守：`AutomationPoint.value` 是 `f32`，
/// 而 `serde_json` 把 `NaN`/`Infinity` **静默写成 `null`**（`json_f32` 的文档明说同一件事）。
/// `curve` 的词表⛔ **不是这里手抄的**：唯一名册是 [`crate::domain::extension_pure::CURVE_NAMES`]
/// （`automation.rs` 那句"⛔ 不复制第二套"同样适用于 schema 侧），它与模型 `CurveType` 的双射
/// 已由常驻判据 `every_name_table_agrees_with_the_model_enum` 钉住；本模块的判据
/// `the_point_curve_roster_matches_what_the_producer_emits` 再钉"广播的词表 = 生产者
/// `curve_name` 的逐变体输出"这一环。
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
/// 拼装点唯一（`domain/engine_state.rs` 的 `send_edges_value`，八字段**恒发**）。
/// 三处可空都有来源：`gainDb` = `RoutingEdge.gain_db: Option<f32>`（`null` = 单位增益，
/// 与 `0.0` **可区分**，这是这条契约的意义所在）；两个 `*Name` = 节点查不到音轨时
/// `map_or(Value::Null, …)` ⇒ 显示名缺席是常态（目标是 bus/master 时按 id 走）。
/// s35：`kind` 由裸 `string` 收紧成 **`const`** —— 依据是生产者自己那行过滤器
/// （`.filter(|edge| edge.kind == RoutingKind::SendToAux)`）：这里**只发发送边**，
/// 所以四条路由词表里有三条永远不会出现。词⛔ 不手抄：值直接由 `serde_json::to_value(RoutingKind::SendToAux)`
/// 取（与线协议同一份 serde 名）。等式由判据
/// `the_sends_roster_pins_the_producer_filter_identity` 用**实测**钉住。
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
/// （它与模型 `DeviceKind` serde 名的等式由常驻判据 `device_kinds_match_the_model_variant_names` 钉住）。
#[must_use]
fn device_kind_enum() -> Value {
    json!({
        "type": "string",
        "enum": crate::domain::notes::DEVICE_KINDS.to_vec()
    })
}

/// s35：`data.track.devices[].params[]` 七键（此前整条 `track` 是一处裸 `["object","null"]`）。
/// 拼装点唯一（`domain/engine_state.rs` 的 `device_chain_value` 里那段 `json!`，七键**恒发**）。
/// 三处可空各有来源：`unit` = 模型 `ParameterValue.unit: Option<String>`（`None` = "无量纲/未标注"，
/// 是一等状态）；`canonicalName` / `effect` = `recognised.map(…)` ⇒ **未识别的参数这两键恒为 `null`**，
/// 那是 `recognised:false` 的机械后果，不是缺件。
/// `value` 声明成可空与 `lane.points[].value` 同一个理由：`f32` 的 `NaN`/`±Inf` 被 `serde_json`
/// **静默写成 `null`**；模型的 `ParameterValue::validate` 拒绝非有限值，所以 `null` 只可能来自
/// 没过校验的路径 —— 如实登记，不假装它是"不可能"。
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
/// 拼装点唯一（同上 `device_chain_value` 的 `devices.push(json!({...}))`，十二键**恒发**）。
/// `paramCount` = `params.len()`、`active` = `!bypassed && kind == InternalEffect`（引擎武装规则）、
/// `effects` = 该设备参数命中的**效果器组 id**（`&'static str`，去重保序 ⇒ 数组，元素是字符串）。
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
/// 这条名册的意义在于它与 `devices[]` **不是一回事**：`inserts` 给的是**名字**
/// （`recognisedParams` / `unrecognisedParams` 两个字符串数组），`devices` 给的是**值**
/// （`params[]` 逐条带 `value` / `unit`）；两处的 `deviceKind` 与 `kind` 是同一个 serde 名。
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
/// 生产者两处拼装：`device_chain_value(track)` 的七键 + `snapshot` 里 `fields.insert("sends", …)`
/// 追加的第八键（**只在点名音轨时**这条路径才被走到，缺省调用整个 `track` 是 `null`）。
/// `sends[]` 复用 [`send_edge_items`]（同一个 `send_edges_value`，与顶层 `data.sends[]` 逐字节同形）。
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
    ])
}

/// s35：`data.stateSources` 十六键（此前是裸 `{"type":"object"}` —— 连"有哪些来源"都不肯说）。
/// 拼装点唯一（`domain/engine_state.rs` 的 `snapshot` 里那份 `json!`）：十六个值全是**字面字符串**
/// （没有 `Option`、没有数字），逐条写明该读数从哪儿取。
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
        ("undoCursor", source()),
        // T-FIX-2005299：顶栏时间码与分支名的来源。
        ("timecode", source()),
        ("branch", source()),
        ("branchPresent", source()),
        ("readingsRevision", source()),
        ("sceneLaunchesApplied", source()),
        // T-FIX-2002225：历史规模读数的来源（与 `session.history*` 同源）。
        ("historyOps", source()),
        ("historyEstimatedBytes", source()),
        ("historyMaxCommits", source()),
        ("historyPrunedTotal", source()),
    ])
}

/// T-FIX-1085：`data.sources[].sampler.ccGateCensus` 的逐键形状。
/// 唯一拼装点是 `domain::sfz::CcGateCensus::to_value`（装载回执与渲染报告共用同一份）。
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
/// 拼装点唯一（`domain/render.rs` 的 `SamplerReport::to_value`）；22 键⛔ **一个都可空不了**
/// （字段表里没有一个 `Option`：`String`/`usize`/`u64`/`bool`/`Vec<String>`）。
/// 第五份报告 A-2 加 `notLoadedSamplePaths` 与 `unreadable` 两键：
/// `missingSamplePaths` 自此只收**文件不存在**，未加载与读不动各有其位。
/// T-FIX-1085 加 `ccGateCensus`：按需装载会把初值下 CC 门控关着的区域判为
/// "不装样本"，没有这份普查就无法把 CC 门控静音与缺样本区分开。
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
/// `sampler` 那一层由 [`sampler_items`]（22 键）给出 —— 两层的唯一拼装点都是
/// `domain/render.rs` 的 `to_value`。
///
/// 可空两处：`peakDbfs` = `json_f32(...)`（缺读数为 `null`）、`sampler` = `Option::map`
/// （"这条轨没绑采样器"是常态）。`peak` 是裸 `Value::from(f32)` ⇒ 同一条 `f32` 的坑，按可空声明。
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

// s31：以下名册填的是 `yeban_render_master` 响应里**十一处裸声明槽** —— 十处
// `{"type":"object"}` 属性槽（`request` / `probability` / `ratchet` / `audio` / `peak` /
// `normalize` / `loudness` / `bwf` / `midiSource` / `contributionsBasis`）加一处
// **连 `items` 都没有**的 `{"type":"array"}`（`contributions`，比裸对象更弱：元素形状完全未声明）。
// 每条名册的**唯一事实源**是 `domain/render.rs` 里那一个 `json!` 拼装点：逐键照它抄，
// ⛔ 不写"理想形状"。两处刻意留弱（`unsupportedCounts` 的开键映射、`ops` 的 56 变体标签联合）
// 由各自的判据点名，理由写在 [`render_master`] 末尾。
//
// `const` 只用在工作量小的**字面量布尔/整数旗标**上（`wired: true` 那类）：它们变假就是
// 契约变了，值得让判据红。散文键（`method` / `semantics` / `note`）只声明 `type` —— 改一个
// 逗号不该强迫改 schema，而把文案钉成 `const` 换来的是"改措辞时必红"，不是"说谎时必红"。

/// s31：`data.request` —— 本次请求的回显（18 键，全部**恒发**）。
/// 拼装点唯一（`domain/render.rs` 的 `RenderRequest::to_value`）。
/// `null` 在这里是**语义**而非缺席：`frames: null` = "没给显式帧数、按工程末端推导"，
/// 与 `data.frames`（实际长度）不是同一个含义（`#252`）；`startTick` / `endTick`
/// 的 `null` = "该端没给、取缺省（起点 0 / 终点全程末端）"。
/// 既有不一致（登记在案，不在本线范围）：`to_value` 还恒发 `sampleLimits`，
/// 本名册未收录它 —— 校验器不查多余键 ⇒ 不影响校验，但名册与回显并不严格同集。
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
        ("masteringClipper", mastering_clipper_roster()),
        ("targetToleranceLu", json!({"type": ["number", "null"]})),
        ("truePeakCeilingDbtp", json!({"type": ["number", "null"]})),
        ("path", json!({"type": ["string", "null"]})),
        ("pathRule", json!({"type": "string"})),
        ("bitDepth", json!({"type": "integer"})),
        ("channels", json!({"type": "integer"})),
        ("contributions", json!({"type": "boolean"})),
        ("threads", json!({"type": ["integer", "null"]})),
    ])
}

/// `data.renderRange` —— 部分渲染的已解析区间（10 键，**条件出现**：
/// 只在请求给了 `startTick` / `endTick` 时；缺省整块不出现 ⇒ 不进 `required`）。
/// 拼装点唯一（`domain/render.rs` 的 `RenderRange::to_value`）。
/// 第五份报告 B-1 加 `coldStart` 键（真区间渲染的起点语义声明；
/// 跨点追补落地后该键写明追补与残余冷启动，键名沿用不改）。
#[must_use]
fn render_range_roster() -> Value {
    roster(&[
        ("startTick", json!({"type": ["integer", "null"]})),
        ("endTick", json!({"type": ["integer", "null"]})),
        ("startFrame", json!({"type": "integer"})),
        ("endFrame", json!({"type": "integer"})),
        ("frames", json!({"type": "integer"})),
        ("fullFrames", json!({"type": "integer"})),
        ("method", json!({"type": "string"})),
        ("statsScope", json!({"type": "string"})),
        ("coldStart", json!({"type": "string"})),
        ("ditherPhase", json!({"type": "string"})),
    ])
}

/// **空轨点名**（`data.emptySources`，3 键）—— 拼装点唯一
/// （`domain/render.rs` 的 `RenderArtifact::details`）。
///
/// 它是 `sourceNodes` / `sources[]` 剔除空轨后的**补偿读数**：被剔掉的轨在这里
/// 按身份点名，⛔ 不静默消失。`count` 恒等于 `trackIds.len()`。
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
/// 拼装点唯一（`domain/render.rs` 里 `map.insert("probability", …)` 那段 `json!`）。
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
/// 拼装点唯一（`domain/render.rs` 的 `AudioAssetReport::to_value`）。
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
/// `before`/`after`/`target` 都是 `f32` ⇒ 声明 `["number","null"]`：`serde_json` 把
/// `NaN`/`Infinity` **静默写成 `null`**（同一口径见 [`automation_point_items`] 的 `value`）。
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

/// C-1 遗留：`masteringClipper` 回显对象（5 键，全数字）。
/// 拼装点唯一（`domain/render.rs` 的 `mastering_clipper_value`）。
/// 请求回显（`data.request.masteringClipper`）与响度块
/// （`data.loudness.masteringClipper`）共用同一形状、同一名册；两处都**可空**
/// （没给 ⇒ `null`），故走 [`nullable_roster`]。
#[must_use]
fn mastering_clipper_roster() -> Value {
    nullable_roster(&[
        ("driveDb", json!({"type": "number"})),
        ("ceilingDb", json!({"type": "number"})),
        ("kneeDb", json!({"type": "number"})),
        ("mix", json!({"type": "number"})),
        ("oversample", json!({"type": "number"})),
    ])
}

/// s31：`data.loudness`（17 键）。拼装点唯一（`LoudnessTarget::to_value`）。
/// ⛔ **不要**把 `LoudnessTarget::failure()` 的那 13 个键并进来：那是带内错误
/// `RENDER_FAILED` 的载荷（错误面），与本条（响应面）是同一结构体的**两个 `json!` 站点**。
/// `verdict` 与 `gainBound` 的词表⛔ 不手抄：直接引用
/// [`crate::domain::render::VERDICT_VALUES`] 与 [`crate::domain::render::BOUND_VALUES`]。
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
        ("crestReductionDb", json!({"type": ["number", "null"]})),
        // T-FIX-49：当前参数下的可达响度上限，与目标越过上限时的诊断块。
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
///
/// `null` 的三种情形都**不是**问题：没给目标、可达上限算不出、目标在上限之内。
/// 非空时逐键给出目标、可达上限、差距、原因分类
/// （[`crate::domain::render::REACHABILITY_CAUSE_VALUES`]）、实际 clipper `mix`
/// （没挂 clipper 时 `null`）、真峰值上限、人读报文，以及**可执行**的补救清单。
/// 拼装点唯一（`domain/render.rs` 的 `LoudnessTarget::reachability`）。
#[must_use]
fn reachability_roster() -> Value {
    nullable_roster(&[
        // 整块只在 `target_lufs` 与 `reachable_lufs` 都有值时出现 ⇒ 这四个数恒有。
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
        // 没挂 clipper 时 `mix` 无从谈起 ⇒ `null`（⛔ 不填 1.0 冒充"全湿"）。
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
/// 里面的 `loudness` 是 `bext` v2 的**哨兵句**、不是 LUFS 读数 —— 它与顶层 `data.loudness`
/// 撞名而含义无关，所以这一槽**故意**不给 `data.loudness` 的名册复用。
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
/// 这一槽一直是 `properties.insert` **单独挂**的（`serde_json` 宏的递归上限，见 [`render_master`]）；
/// 名册装进自己的函数后深度与键数无关，但⛔ 不动那块字面量的写法。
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
/// 拼装点唯一（`domain/render.rs` 的 `TrackContribution::to_value`）。
/// 两个差值是 `Option<f64>`：`null` 的字面意思是"这条轨没留下任何 24-bit 级变化"
/// **或**"渲染前它已经 mute"（口径全文在 [`contributions_basis_roster`] 的 `nullMeans` 里）。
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
/// 整块**可选**（缺省时不出现）⇒ 它⛔ 不进 [`render_master`] 的 `required`；
/// 但一旦存在，这 8 个键**全发** ⇒ 名册里的 `required` 是实打实的。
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

/// s32：`data.automation`（14 键）—— 音量自动化的**逐泳道读数**。
///
/// 为什么它是本票而不是又一次"顺手填一格"：s31 把 11 处**裸对象槽**填完之后，
/// 静态对账（生产者 `details()` 的键集 ↔ schema 的 `properties`）剩下的**唯一一处**
/// 是**连条目都没有**的 `automation` —— 既不在 `required`，也不在 `properties`。
/// 拼装点唯一（`domain/render.rs` 的 `AutomationReport::to_value`）。
///
/// 三处 `const` 是有单一来源可指的定长数组（`targetsSupported` / `targetsUnsupported` /
/// `appliedDeviceParamNames`），⛔ 不是这里手抄的：值来自 `domain::render` 与
/// `yeban_render` 的常量本身。剩下四条散文键（`evaluator` / `smoother` /
/// `granularity.curve|smoothing` / `domainTransfer.ratio|adr|denominator`）没有可指的名册，
/// 只声明类型 —— 改措辞不该红一条契约（s31 定的同一条口径）。
#[must_use]
fn automation_roster() -> Value {
    roster(&[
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
        ("lanes", json!({"type": "integer"})),
        ("evaluableLanes", json!({"type": "integer"})),
        ("appliedLanes", json!({"type": "integer"})),
        ("unsupportedLanes", json!({"type": "integer"})),
        (
            "tracks",
            json!({"type": "array", "items": automation_track_items()}),
        ),
    ])
}

/// s32：`data.automation.granularity`（3 键）。`blockSize` 是定长整数 ⇒ 指到
/// `yeban_render::render::L1_BLOCK_SIZE` 本身（⛔ 不写第二份 128）。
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
/// `node` 是 `EntityId` 的规范串、`track` 是轨名（可空串，⛔ 不是 `null`）。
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
/// 拼装点 = `AutomationLaneReport::to_value`，八个键**为 `null` 是常态**：
/// 空泳道 ⇒ `firstTick`/`lastTick`/`firstValue`/`lastValue` 四个 `null`；
/// 非 `DeviceParam` 目标 ⇒ `resolvedDeviceId`/`resolvedParamName`/`unresolved` 三个 `null`
/// （生产者文档明说"⛔ 不静默省略键"）；`staticValue` 不可对账时也是 `null`。
///
/// 两个词表⛔ 不手抄：`target` 指 [`crate::domain::render::TARGET_VALUES`]（五个变体名），
/// `writeMode` 指 [`crate::domain::notes::LANE_WRITE_MODES`]（解析器在读的那份四个名字，
/// `op_schema.rs` 也引用它）。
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
///
/// 为什么必须一份：这一槽的生产者是**同一个函数** `domain::section_build::summarize_ops`
/// —— `domain/mod.rs` 里 `dryRun` 预览（`preview.insert("willCreate", …)`）与
/// `apply_propose` 回执（`let will_create = …`）两处都调它，注释明写"因此不可能漂移"
/// ⇒ 三处广播的键集合是同一份代码的输出，⛔ 三份手抄。
///
/// 八个键**全进** `required`：`summarize_ops` 的返回是逐字 `json!({...八键})` 字面量，
/// 六条清单恒发。宏调用（`yeban_set_macro`）展开的是别的 op 变体 ⇒ 清单是**空数组**、
/// 键仍在场 ⇒ 把六条写成"可缺省"就是假话，也会让防掏空失去读数。
///
/// 两处词表的不同处理：`tracks[].kind` 的 `enum` **引用**唯一名册
/// `domain::notes::TRACK_KINDS`（等式由常驻判据 `track_kinds_match_the_model_variant_names`
/// 钉住）；`routingEdges[].kind` ⛔ 不上 `enum` —— 那份封闭词表登记在
/// `schemas/project.schema.json`，`op_schema.rs` 的输入侧已另有一份，这里再抄就是**第三份手抄**。
#[must_use]
fn will_create_roster() -> Value {
    roster(&[
        ("opCount", json!({"type": "integer"})),
        // T-FIX-1155：音符数的显式汇总（create:true 的音符编在 AddClip 里）。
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
/// 两个 tick 是 `u64`（`SectionV3::{start_tick,end_tick}`），⛔ 不会是负数或小数。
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
/// `notes` 是**音符条数**（`clip.content.notes().map_or(0, BTreeMap::len)`），
/// 不是音符数组 —— 名字容易读成后者，所以类型在这里必须写实。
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
/// `gainDb` 可空是真话：`RoutingEdge.gain_db` 是 `Option<f64>`，单位增益即 `null`。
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
///（`SectionPlan::sound_sources`，`plan_propose_section` 随 `Plan::Propose` 带到响应）。
/// `kind` 三值：`default-instrument`（新轨或复用无音源轨装的默认乐器）、
/// `drum-machine`（鼓轨装的默认鼓机）、`existing`（复用轨沿用已有音源）。
/// 轨名/声部名以 `trackId` 连 `willCreate.tracks[]`，不在此处重复（BASELINE-006 预算）。
/// `deviceId` 可空是真话：沿用已有采样器绑定时没有设备身份，`detail` 带采样器路径。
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
/// `domain::apply_propose`，[MCP-TOOL-005] 广播面扩展票）。
fn propose_section() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_propose_section 成功响应的 data",
            "缺省形状: `pendingMerge:true` / `projectUnchanged:true` / `mergeTool:\"yeban_merge_proposal\"`。**两种成功形状** (按 `autoMerge` 分支): `autoMerge:true` 时多出 `autoMerged` (恒 `true`) 与 `merge` (= `yeban_merge_proposal` 的全字段回执, 不含嵌套 `commitModel`), 并翻值 `pendingMerge` / `projectUnchanged` → `false`、`mergeTool` → `\"applied-in-process:autoMerge\"`; `autoMerged`/`merge` 不进 `required`。`proposal` 缺省是**摘要**, 仅 `includeOps:true` 时多一个 `ops` 键。`warnings[]` 与 `yeban_edit_notes` 同一份 plan 阶段读数, 可能为空数组。`soundSources[]` 逐条说明每条生成轨的音源（`kind` 三值：`default-instrument` / `drum-machine` / `existing`），恒带。`resolvedParams[]` 回显 theory 路径解析后的结果（`{name,value}`：`scale` / `progression` / `chords`，逐条含 `bar`/`startTick`/`durationTicks`/`root`/`symbol`/`degree`），`materialSource:\"project\"` 时为空数组（恒带）。`resolvedIds` 恒带（本工具不解析名字/序号，恒为空对象）；`nextStep` 恒带（待合并时给合并工具与 `proposalId`，已落 main 时给渲染建议）。",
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
///
/// 来源：`domain::apply_propose` 的 `ToolResponse::success(json!({…}))`。
fn edit_notes() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_edit_notes 成功响应的 data",
            "缺省形状 `pendingMerge:true` / `projectUnchanged:true` / `mergeTool:\"yeban_merge_proposal\"`。`proposal` 为摘要；`includeOps:true` 时多 `ops`。两种成功形状：`autoMerge:true` 时多 `autoMerged`（true）与 `merge`（`yeban_merge_proposal` 全字段回执，不含嵌套 `commitModel`），并把 `pendingMerge`/`projectUnchanged` 翻为 false、`mergeTool` 改为 `\"applied-in-process:autoMerge\"`；`autoMerged`/`merge` 不进 required。`warnings[]` 报非阻断：`unrecognisedEffectParam`（带 `knownParams`）/`deviceOnSilentTrack`，可为空。`resolvedParams` 回显 `setParam` 命中。`clip:{clipId,name,kind,noteCount,endTick}` 与 `placement:{trackId,placementId,clipId,startTick,durationTicks,loop}` 是条件读数，不声明进 `properties`；`placement.add` + `autoMerge:true` 落地后顶层 `createdPlacementId` 等于 `willCreate.placements[0].id`，可立即 move/fade；未合并或 `dryRun` 不带。`insertedDeviceIds` 回显本批分配的 deviceId（恒带，无插入时为空数组）。`createdTrackIds` 回显本批新建音轨的身份（包括省略 trackId 时的服务端派生值；恒带，无新增时为空数组）。`willCreate.noteCount` 是音符总数；`willCreate.opCount` 是**编译后模型 op 数**。",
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
            "insertedDeviceIds": {"type": "array", "items": {"type": "string"}},
            "createdTrackIds": {"type": "array", "items": {"type": "string"}},
            "proposal": proposal_detail_schema(),
            "samplerWarnings": {"type": "array", "items": missing_sample_items()},
            "autoMerged": {"type": "boolean"},
            "merge": merge_shape_roster(),
            "resolvedParams": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["trackId", "slotIndex", "paramIndex", "resolvedParamName"],
                    "properties": {
                        "trackId": {"type": "string"},
                        "slotIndex": {"type": "integer", "minimum": 0},
                        "paramIndex": {"type": "integer", "minimum": 0},
                        "resolvedParamName": {"type": "string"}
                    },
                    "additionalProperties": false
                }
            },
            // ⭐ T-FIX-563：名字/序号解析的回显（恒带；没有走名字/序号时为空对象）
            // 与下一步建议（恒带；待合并时给合并工具与 `proposalId`，已落 main 时给渲染建议）。
            "resolvedIds": resolved_ids_schema(),
            "nextStep": next_step_schema(),
            // T-FIX-741 / T-FIX-1051: `clip` / `placement` 是**按调用形态条件出现**的
            // 派生读数（工程级 `setTempo` 合法地两键全无）。它们**刻意不进**本 schema 的
            // `properties`：`validate_complete` 要求声明的每个键必现，声明它们会让
            // schema 与合法响应互相矛盾（`props_176` 的注释与 T-FIX-847 已钉死这一点）。
            // 片段形态仍由该测试单独核读数值；⛔ 不要为了“多写几个字段”把条件键抬成常驻。
            // T-FIX-831 / T-FIX-1051: 本次新加音符的折算 tick 回显。该键**恒发**（
            // 没加音符时为空数组），因此不进 required 也能被 validate_complete 看到；
            // ⛔ 不要把“某些路径没有”写成 schema 的常态。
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
/// [`propose_section`] 共用拼装点 `domain::apply_propose`，形状逐字同源）。
fn set_macro() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_set_macro 成功响应的 data",
            "宏调整展开为级联自动化 op 后走**同一条**提案路径 ⇒ 形状与 `yeban_edit_notes` 相同: 缺省 `pendingMerge:true` / `projectUnchanged:true`; `autoMerge:true` 时多出 `autoMerged` / `merge` 并翻值。`willCreate` 与另两个提案类工具共用同一份名册: 宏展开的是自动化类 op ⇒ 六条清单恒为空数组, 但八个键恒在; `opKinds` 反映宏展开的自动化形态。`proposal` 缺省是摘要, 仅 `includeOps:true` 时多 `ops` 一键",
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
            // ⭐ T-FIX-563：名字/序号解析的回显（恒带；没有走名字/序号时为空对象）
            // 与下一步建议（恒带；待合并时给合并工具与 `proposalId`，已落 main 时给渲染建议）。
            "resolvedIds": resolved_ids_schema(),
            "nextStep": next_step_schema()
        }),
    ))
}

/// s33：`data.merge` 那一槽与 [`merge_proposal`] 的**同一份**形状体（键集合逐字同源）。
///
/// 为什么必须一份而不是两份手抄：autoMerge 分支把 `apply_merge` 的成功 `data` **原样**
/// 塞进三个提案类工具的 `data.merge`（`domain/mod.rs` 里
/// `object.insert("merge", merged_data)`）⇒ 四处的键集合是同一份代码的输出，
/// 这正是 [ADR-0029] D2 那句"同一把锁内背靠背、不可能漂移"在 schema 侧的落点。
///
/// 这份体**只写类型、不写 `const`**，是刻意的：同一份体要同时喂两种形状的外层
/// `yeban_merge_proposal`（那里 `merged` 恒 `true`、`alreadyMerged` 两种取值都出现），
/// 把恒值写进共有体就会让其中一处变成假话 ⇒ 恒值轴留给各自的外层。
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
        // 生产者是 `map_or(Value::Null, |json| digest_of(…))`（`domain::apply_merge`）⇒
        // `null` 在类型上是可达的，声明成可空是真话而非保守。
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
        "proposal": proposal_detail_schema()
    })
}

/// s33：三个提案类工具里 `data.merge` 那一槽（此前是**三处**裸 `{"type":"object"}`）。
///
/// `required` 与外层 [`merge_proposal`] **不同**，且这是现读的真话：`data.merge` 只有
/// **一种**形状 —— 拼装点合并的是**刚刚创建、状态恒为 `Open`** 的那条提案
/// （`domain::apply_propose` 里 `proposal_id` 就地生成后立刻 `apply_merge`），
/// 于是 `apply_merge` 的幂等臂（`ProposalStatus::Merged`）与拒绝臂在这条路径上不可达
/// ⇒ 九个键全为恒发。外层保留六条 `required` 是因为**那里**两种形状都会出现。
///
/// ⛔ 这里**没有** `commitModel`：派发器只把 `commitModel` 注入**外层** `data`
/// （`crate::tools` 的注入点），`data.merge` 是 `apply_merge` 未经注入的原始 `data`。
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
            "只改记录、**绝不**删除。两种形状: 对**已经**被拒绝的提案再拒一次 ⇒ 短形状 (只有 `rejected` / `alreadyRejected` / `proposal` 摘要); 真的拒绝一次 ⇒ 长形状 (多出 `archived` 与 `reason`, 且 `proposal` 换成**完整载荷**, 无条件带 `ops`) ⇒ `archived` / `reason` 不进 `required`。`rejected` 两形状都恒 `true`。已合并的提案走**失败**回执 (`Conflict`)。`commitModel` = `none` (拒绝不产生工程提交)",
        ),
        &["rejected", "alreadyRejected", "proposal"],
        json!({
            "rejected": {"type": "boolean", "const": true},
            "alreadyRejected": {"type": "boolean"},
            "archived": {"type": "boolean", "const": true},
            "reason": {"type": "string"},
            "proposal": proposal_detail_schema()
        }),
    ))
}

/// s35：`yeban_edit_automation` 的 `data.target` —— 五个变体的载荷（此前是一处裸 `["object","null"]`）。
///
/// 生产者唯一（`domain/automation.rs` 的 `AutomationEdit::data()` ⇒ `serde_json::to_value(self.target)`），
/// 而 `yeban_model::AutomationTarget` 上**没有任何 serde 属性** ⇒ **外部标签**：载荷恒为
/// `{"<变体名>": {…}}`，内键**逐字是 snake_case 字段名**；`EntityId` 的手写 `Serialize` 发字符串，
/// 三个 `*_index` 是 `usize` ⇒ 整数。
///
/// "恰好一键"与"不许出现第六个变体名"**写不进机器判据**：校验器只实现六种关键字
/// （`type`/`required`/`const`/`enum`/`properties`/`items`，缺 `min/maxProperties` 与 `propertyNames`，
/// 见 §22.22 路线甲）⇒ 外层如实留弱（**不写** `required`），内层逐变体钉 `required`。
/// 变体名的单一来源是 [`crate::domain::render::TARGET_VALUES`]，等式由判据
/// `the_target_variant_names_are_the_producers_word_table` 钉住（⛔ 第三份手抄）。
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
        // `#341`：MIDI CC（`controller` 是 0..=127 的整数）。
        "MidiCc": roster(&[("track_id", id()), ("controller", index())])
    })
}

/// s35：`AutomationReading::to_value` 的六键（拼装点唯一，六键**恒发**）。
/// `automationValue` 声明成可空是真话不是保守：生产者
/// `self.automation_value.map_or(Value::Null, Value::from)` —— `Option<f32>` 的 `None`
/// 含义是"这条 lane 在该 tick 没有求值出自动化值"（与 `0.0` **可区分**，这就是这条契约的意义）。
/// 一份名册喂**两处**裸 array：`data.read.values[]` 与 `data.valuesAfter`。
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
/// 非空时七键恒发）。`curve` 上 `enum` 的词表⛔ 不是这里手抄的：
/// 唯一名册是 [`crate::domain::extension_pure::CURVE_NAMES`]（与 `lane.points[]` 同一份）。
/// `oldValue` 可空 = "这条 lane 此前没有该 tick 的点"。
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
/// 生产者 `self.domain.map_or(Value::Null, |(min, max)| json!({"min", "max"}))`
/// ⇒ `null` = 这条 lane 没有声明定义域（常态），非空时**两键恒发**。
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
            // ⭐ T-FIX-563：名字/序号解析的回显（恒带；没有走名字/序号时为空对象）
            // 与下一步建议（写成功时为对象、只读时为 `null`；本工具键始终在）。
            "resolvedIds": resolved_ids_schema(),
            "nextStep": nullable_next_step_schema(),
            "readOnly": {"type": "boolean"},
            "lane": {
                "type": "object",
                "required": ["exists", "readEnabled", "writeMode", "unit", "domain", "pointCount", "points"],
                "properties": {
                    "exists": {"type": "boolean"},
                    "readEnabled": {"type": "boolean"},
                    "writeMode": {"type": ["string", "null"]},
                    "unit": {"type": "string"},
                    "domain": automation_lane_domain(),
                    "pointCount": {"type": "integer"},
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
///
/// `required` 只放两条分支都恒有的字段：`alreadyOpen:true` 的幂等分支不返回
/// `created` / `historyCommits` / `embeddedPresets` / `seed` / `lockFile`，
/// 把它们写进 `required` 会把真实响应判成违规。分支字段仍逐一声明在
/// `properties` 里，判据用 [`validate`] 对真实响应核型（不用 `validate_complete`）。
fn open_project() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_open_project 成功响应的 data",
            "`alreadyOpen:true` 是同一工程的幂等重开，此时不重建历史，也不返回 `created` / `historyCommits` / `embeddedPresets` / `seed` / `lockFile`。`missingAudioAssets[]` 非阻断：引用了不在工程索引里的音频资产，逐条给 `asset` 与 `message`。`sample` / `ephemeralSampleCopy` / `tempCopyCleanup` 只出现在 sample-only 临时副本分支。`project` 是稀疏工程摘要。",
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
            "projectDigest": {"type": "string"},
            "project": {"type": ["object", "null"]},
            "seed": {"type": ["object", "null"]},
            "sample": {"type": "string"},
            "ephemeralSampleCopy": {"type": "boolean"},
            "tempCopyCleanup": {"type": "string"}
        }),
    ))
}

/// `yeban_save_project` 的成功响应 `data`（落盘 / 跳过落盘两条形状）。
///
/// `saved:false, skipped:true` 分支只带 `reason` 与读数，不带 `atomic` / `assets` /
/// `historyCommits` / `forced` / `saveAs` / `readOnly`；`required` 只放两条分支
/// 都有的字段。另存为成功后活跃工程切到新路径，`saveAs:true` 与 `readOnly:false`
/// 一并出现；原 sample-only 临时副本的清理读数只在真的退休了副本时出现。
fn save_project() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_save_project 成功响应的 data",
            "`saved:true` 表示新内容已经原子落盘；`saved:false, skipped:true` 表示内存与磁盘的文档/提案摘要一致，本次没有写盘（`force:true` 可强制；该分支另带人话 `reason`，但它是自由文本，不放进本 schema 的机器核对面）。`durabilityWarning` 是“已提交但目录项未确认持久化”的警告，`null` 表示完全落盘；有警告仍是 `saved:true`。`missingSamples.items[]` 是本次内嵌样本的缺失清单（跳过落盘分支同样给出）。`pendingProposals[]` 只在不丢提案时出现。",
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
///
/// `saveFirst:true` 时先走保存，`saved` 为真；`saveFirst:false` 且工程脏时仍会
/// 关闭，但必须以 `discardedUnsavedEdits:true` 与 `warning` 响亮报告被丢弃的编辑。
/// `releasedLockFile` 在只读工程/无锁时为 `null`。
fn close_project() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_close_project 成功响应的 data",
            "关闭成功即 `closed:true`。`releasedLock` 表示本次确实释放了独占写锁（只读工程为 `false`）；`releasedLockFile` 给出锁文件路径或 `null`。sample-only 临时副本分支额外给 `ephemeralSampleCopy` / `tempCopyRemoved` / `tempCopyCleanupError`。`saveFirst:false` 关闭脏工程会带 `discardedUnsavedEdits:true` 与 `warning`，⛔ 不静默丢弃。",
        ),
        &[
            "closed",
            "path",
            "saveFirst",
            "saved",
            "releasedLock",
            "releasedLockFile",
            "commitCount",
        ],
        json!({
            "closed": {"type": "boolean", "const": true},
            "path": {"type": "string"},
            "saveFirst": {"type": "boolean"},
            "saved": {"type": "boolean"},
            "releasedLock": {"type": "boolean"},
            "releasedLockFile": {"type": ["string", "null"]},
            "commitCount": {"type": "integer"},
            "ephemeralSampleCopy": {"type": "boolean"},
            "tempCopyRemoved": {"type": "boolean"},
            "tempCopyCleanupError": {"type": "string"},
            "discardedUnsavedEdits": {"type": "boolean"},
            "warning": {"type": "string"}
        }),
    ))
}

/// `yeban_query_project` 的成功响应 `data`（只读）。
///
/// `project` 是工程稀疏视图（字段由 `fields` 选择器决定，故只声明到 object 层）；
/// `entities[]` 是分页后的实体索引，`kind` 取 `track` / `section` / `scene` / `clip`，
/// 轨道额外带 `trackKind`。`page` 的 `total` 是未分页的总数，`returned` 是本页条数，
/// `limitClamped` 表示请求的 `limit` 被服务端上限收紧。
fn query_project() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_query_project 成功响应的 data",
            "`project` 是稀疏工程视图（`fields` 为空时给顶层摘要，`clip_pool` 只给摘要）；`entities[]` 是分页后的实体索引；`page` 给出 `limit` / `offset` / `total` / `returned` / `hasMore` / `limitClamped`。`historyCommits` 是工程提交历史条数。",
        ),
        &["project", "entities", "page", "historyCommits"],
        json!({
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
            "historyCommits": {"type": "integer"}
        }),
    ))
}

/// `yeban_query_engine_state` 的成功响应 `data`（只读）。
fn query_engine_state() -> Value {
    with_commit_model(finish(
        envelope(
            "yeban_query_engine_state 成功响应的 data",
            "三份状态各有唯一来源 (`stateSources` 逐条给出)。`track` 只在给了 `trackId` 时是对象, 缺省是 `null`; `sends` 同样只在点名音轨时出现。`readingsStream` 只在给了 `since` 时出现。`session.undoCursor` = 可撤销步数 = 已应用的 op 数 (与 `yeban_undo` 响应的 `before.undoable` 同一个数；`session.timecode` = 走带位置按工程拍号网格格式化的顶栏时间码，`session.branch` = 活跃分支真名（无分支时 `null` + `branchPresent: false`）)",
        ),
        &["session", "engine", "track", "stateSources"],
        json!({
            "session": {
                "type": "object",
                "required": [
                    "playheadTicks", "isPlaying", "transportState", "ticksPerBeat",
                    "playheadBar", "playheadBarOffsetTicks", "taskCount",
                    "pluginPids", "openWindowCount", "undoCursor",
                    "timecode", "branch", "branchPresent"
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
                    // `#177` 坑⑪：口径 = 可撤销步数（= 从根算起已应用的 op 数），
                    // 与 `yeban_undo` 响应的 `before.undoable` **逐值相同**。
                    "undoCursor": {
                        "type": "integer",
                        "description": "撤销游标位置 = 从根算起**已应用**的 op 数 = 现在还能撤销的步数（与 `yeban_undo` 的 `before.undoable` 同一个数；`#177` 之前是'已撤销步数'，两个读数会差一个数）"
                    },
                    // T-FIX-2005299：顶栏时间码同款（`BBB.BB.TTT`，非法拍号时 `tick N`）与分支名
                    // （无分支时 `branch` 为 `null` + `branchPresent` 为 `false`）。
                    "timecode": {"type": "string"},
                    "branch": {"type": ["string", "null"]},
                    "branchPresent": {"type": "boolean"},
                    // T-FIX-2002225：历史规模读数（与 `yeban_undo` 响应的同名四键同源；
                    // `historyEstimatedBytes` 是浅层估计，见 `HistoryStats`）。
                    "historyOps": {"type": "integer"},
                    "historyEstimatedBytes": {"type": "integer"},
                    "historyMaxCommits": {"type": "integer"},
                    "historyPrunedTotal": {"type": "integer"}
                }
            },
            "engine": {
                "type": "object",
                "required": [
                    "sampleRate", "sampleRateSource", "bufferFrames", "bufferSource",
                    "mirrorPresent", "readingsRevision", "sceneLaunchesApplied",
                    "sceneLaunchesAppliedSource"
                ],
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

/// `yeban_render_master` 的成功响应 `data`（全部是**实测**数字）。
fn render_master() -> Value {
    // `#251`/`#268`：`midiSource` 在 `finish` 之后单独插入 —— 这份 `json!` 的键数已经贴着
    // `serde_json` 宏的递归上限（默认 128），再往字面量里加一个键就会
    // `recursion limit reached`。单独插入与写在字面量里是**同一份** schema。
    let mut schema = finish(
        envelope(
            "yeban_render_master 成功响应的 data",
            "全部字段都是实测值。`peak.before|after` 是归一化前后的浮点母带样本峰值 (⛔ 不是文件峰值); 文件削波读数是顶层 `clippedSamples`, 样本间过冲是顶层 `truePeakDbtp`; 无法测量时是 `null`。`warnings[]` 非阻断：削波一条 `code:\"exportClipping\"` (含 `suggestedTrimDb` / `loudestSource` / `hint`)；可闻轨上资产索引有、CAS 池无字节的片段一条 `code:\"missingAudioAssets\"` (逐片段含 `hash` / `track` / `clip` / `placement` / `originalPath`)；可闻静音源一条 `code:\"silentSources\"`，否则空数组；不自动改增益。`sources[].peak` / `.peakDbfs` 是逐源峰值 (源节点输出, ⛔ 不含插入链与路由边增益)。顶层 `midiSource` 明说 MIDI 音源是引擎 `SynthEngine`; 带 SFZ 采样器的轨见 `sources[].sampler`。侧链三读数: `sidechainEdgesSummedAsOrdinaryAudio` 恒为 `0` / `sidechainEdgesInRoutingGraph` / `sidechainEdgesDeclaredWithoutKeyInput`。逐件链两读数: `laneChainsDeclared` / `laneChainsUnapplied`。`contributions:true` 时额外出现 `contributions[]` 与 `contributionsBasis`; 给 `startTick`/`endTick` 时额外出现 `renderRange` (统计与 `targetLufs` 只算区间)。`automation` 是逐泳道读数",
        ),
        &[
            "rendered",
            "request",
            "path",
            "format",
            "container",
            "sampleRate",
            "channels",
            "bitDepth",
            "frames",
            "durationSeconds",
            "blocks",
            "blockSize",
            "bytes",
            "headerBytes",
            "payloadBytes",
            "sha256",
            "masterDigest",
            "longestPathFrames",
            "latencySource",
            "nodeCount",
            "sourceNodes",
            "emptySources",
            "sources",
            "midiSource",
            "probability",
            "ratchet",
            "audio",
            "peak",
            "clippedSamples",
            "truePeakDbtp",
            "headroomDb",
            "warnings",
            // T-FIX-1427：稳定的顶层摘要（削波等数据丢失级读数不必递归翻 warnings）。
            "summary",
            "normalize",
            "loudness",
            "atomic",
            "strategy",
            "dither",
            "bwf",
            "automation",
            "unsupported",
            "unsupportedCounts",
            "sidechainEdgesSummedAsOrdinaryAudio",
            "sidechainEdgesInRoutingGraph",
            "sidechainEdgesDeclaredWithoutKeyInput",
            "laneChainsDeclared",
            "laneChainsUnapplied",
            "projectDigest",
            "renderedAtUnixMs",
        ],
        json!({
            "rendered": {"type": "boolean"},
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
            "normalize": normalize_roster(),
            "loudness": loudness_roster(),
            "atomic": {"type": "boolean"},
            "strategy": {"type": "string"},
            "dither": {"type": "string"},
            "bwf": bwf_roster(),
            "unsupported": {"type": "array", "items": {"type": "string"}},
            // s31：这**一处**如实留弱 —— `unsupportedCounts` 是开键映射
            // （`BTreeMap<&'static str, u64>` 直译成对象），键集是 `KNOWN_UNSUPPORTED_KEYS`
            // 的**子集**且可以为空 ⇒ 校验器的六个关键字里没有能表达"键名来自这张表"的
            // （`propertyNames` / `additionalProperties` 都不支持）。判据
            // `the_unsupported_counts_slot_stays_weak_on_purpose` 把"它仍然只有 type"钉成读数；
            // 另一处留弱（`proposal.ops`）已由 s30 的
            // `the_three_item_slots_delegate_to_their_rosters_while_ops_stays_weak` 钉住。
            "unsupportedCounts": {"type": "object"},
            "projectDigest": {"type": "string"},
            "renderedAtUnixMs": {"type": "integer"}
        }),
    );
    if let Value::Object(map) = &mut schema
        && let Some(Value::Object(properties)) = map.get_mut("properties")
    {
        // T-FIX-1427：`summary` 同样单独插入（json! 递归上限），与 required 里那一条对应。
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
        // **空轨点名**（本支）：与 `midiSource` 同一条理由单独插入 —— 这份字面量的
        // 键数贴着 `serde_json` 宏的递归上限，往字面量里加一个键就 `recursion limit
        // reached`（实测）。放在这里与写在字面量里是**同一份** schema。
        properties.insert("emptySources".to_owned(), empty_sources_roster());
        // s32：`data.automation` 此前**完全没有条目**（既不在 `required` 也不在 `properties`），
        // 而它是每次成功渲染都发的一整块逐泳道读数 ⇒ 这一槽是新补的，不是"把裸对象填紧"。
        properties.insert("automation".to_owned(), automation_roster());
        // `#315`：两个侧链读数同样是**单独插入**（同一处递归上限），
        // 与 Required 里的两条一一对应。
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
        // 逐件处理线期 2：逐件链两个读数同样是**单独插入**（同一处
        // 递归上限），与 Required 里的两条一一对应。
        properties.insert("laneChainsDeclared".to_owned(), json!({"type": "integer"}));
        properties.insert("laneChainsUnapplied".to_owned(), json!({"type": "integer"}));
        // `ADR-0020`：可选键 ⇒ ⛔ 不进 `required`（缺省时它们不存在）。
        properties.insert(
            "contributions".to_owned(),
            json!({"type": "array", "items": contribution_items()}),
        );
        properties.insert(
            "contributionsBasis".to_owned(),
            contributions_basis_roster(),
        );
        // 部分渲染：同样是条件键（只在请求给了 `startTick` / `endTick` 时
        //    出现）⇒ ⛔ 不进 `required`。
        properties.insert("renderRange".to_owned(), render_range_roster());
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

/// 撤销 / 重做的**同一份**回执形状：只有"这次到底做没做"那个键名随动词变。
///
/// 为什么做成构造器而不是两份字面量：`apply_redo` 的 `json!` 与 `apply_undo` 的键集是
/// **逐字镜像**（实测：`requestedSteps`/`steps`/`undoneTotal`/`opKinds`/`branch`/
/// `projectDigest`/`cursorPersisted`/`before`/`after` 九个同名同序），抄两遍就等于把
/// "两份清单会漂移"这个本票要治的病搬进生产代码。
fn steps_receipt(verb_key: &str, tool_name: &str, description: &str) -> Value {
    let mut properties = json!({
        "requestedSteps": {"type": "integer"},
        "steps": {"type": "integer"},
        "undoneTotal": {"type": "integer"},
        "opKinds": {"type": "array", "items": {"type": "string"}},
        "branch": {"type": "string"},
        "projectDigest": {"type": "string"},
        "cursorPersisted": {"type": "boolean", "const": false},
        "before": undo_display_schema(),
        "after": undo_display_schema()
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

// ===========================================================================
// `get_song_overview` 的输出 JSON structs（设计稿 `~/workspace/yeban-songmap-design.md`
// §8.2 的形状，小节级列式数组）。
//
// 为什么住在这里而不是 `domain/song_overview.rs`：本模块是"成功响应的 `data`
// 形状"的**唯一**落点（见模块头）；`handler`（`song_overview::plan_song_overview`）
// 只做"取 provider 数据 → 按 §8.2 量化取整 → 序列化"，形状本身由这里的 struct
// 定死 —— "发出去的 JSON 长什么样"只有这一处能改。
//
// `for_tool("get_song_overview")` 仍返回 `None`（**不广播** `outputSchema`）：
// 扩展工具的既有口径（`yeban_list_proposals` 的判据钉着"`None` 不是空对象"）
// 是"没写 schema 的工具不广播"。本工具的 `data` 形状由这里的 struct + 新测试
// `tests/song_overview.rs` 的逐字段反校钉住，而不是由广播面钉住；
// 广播面（`COVERED_TOOLS`）的扩面是另一次切片的事，⛔ 不在本轮顺手改；
// 本模块的 `COVERED_TOOLS.len()` 断言与 `props_176.rs` 的广播面判据必须同步。
// ===========================================================================

/// §8.2 的 8 频段定义（Hz，[低端，高端），与设计稿 §4.1 的表逐字一致）。
///
/// **唯一**事实源：`song_overview` 的 stub 与将来的 dsp provider 都从这里读，
// ⛔ 不在各自文件里手抄第二份。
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
///
/// 量化口径（§8.2）：归一化指标保留 2 位小数（0.00–1.00），响度与频段能量保留
/// 1 位小数（单位 dB）。取整由 `domain::song_overview` 的 handler 在序列化前做，
// struct 本身只定形状 —— "几位小数"不在类型里，⛔ 不要在这里发明第二套口径。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SongOverview {
    /// 契约版本（§8.2 示例：`"1.2"`；1.1 起加 `repetition`；1.2 起加 `frequency_clash`）。
    pub schema_version: String,
    /// 快照所属**工程身份**（`YebanProjectV1::id` 的 26 字符规范文本，T-FIX-525）。
    ///
    /// 可比性判据用它区分"同一首歌的两个保存点"与"两首不同的歌"；
    /// 旧 1.2 快照没有这一格 ⇒ `None`，由比对侧按"无法证明同一工程"拒绝，
    /// ⛔ 不静默放行。序列化时缺省省略 ⇒ 旧金标 JSON 逐字节不变。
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
    /// 小节级列式数组（`resolution: "bar"` 时一小节一行；`"beat"` 时一拍一行，
    /// 此时每行多一个 `beat` 键 = 该拍在小节内的序号 1..=拍号拍数）。
    pub bar_series: Vec<BarRow>,
}

/// `repetition`（设计稿 §8.2 追加，schema 1.1）：段内自相似度摘要。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RepetitionSummary {
    /// 相似度最高的前 5 对小节（降序；间隔 ≥ 4 小节）。
    pub best_matches: Vec<BestMatch>,
    /// 机械指数（0–1，保留 2 位小数）：最佳非邻匹配 ≥ 0.95 的小节占比。
    pub mechanical_index: f64,
    /// 成段重复（连续 ≥ 4 小节、逐小节匹配到前面某段）。
    pub repeated_passages: Vec<RepeatedPassage>,
}

/// `repetition.best_matches[]` 的一条。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BestMatch {
    /// 较早的小节（1 起）。
    pub bar_a: u64,
    /// 较晚的小节（1 起；`bar_b - bar_a >= 4`）。
    pub bar_b: u64,
    /// 余弦相似度（0–1，保留 2 位小数）。
    pub similarity: f64,
}

/// `repetition.repeated_passages[]` 的一条。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RepeatedPassage {
    /// 重复段的小节区间 `[起, 止]`（含端点）。
    pub bars: [u64; 2],
    /// 匹配到的源段区间 `[起, 止]`（含端点；与 `bars` 同长）。
    pub source_bars: [u64; 2],
    /// 该段逐小节相似度的均值（0–1，保留 2 位小数）。
    pub mean_similarity: f64,
}

/// `frequency_clash`（设计稿 §8.2 追加，schema 1.2；Wang 2026-11-11 13:17 定：
/// 以频谱重叠度为主，不再二值定性）：分轨频率打架摘要。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrequencyClashSummary {
    /// 重叠组总数（截断前）。
    pub total_groups: u64,
    /// 全曲总体重叠度（全部参评重叠度的均值，0–1，保留 2 位小数；无参评时 0.0）。
    pub overall_overlap: f64,
    /// 每小节总体重叠度（只含至少一处参评的小节，按小节升序）。
    pub bar_overlaps: Vec<BarOverlap>,
    /// 按重叠度降序的前 20 条。
    pub entries: Vec<FrequencyClashEntry>,
}

/// `frequency_clash.bar_overlaps[]` 的一条。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BarOverlap {
    /// 小节号（1 起）。
    pub bar: u64,
    /// 该小节全部参评重叠度的均值（0–1，保留 2 位小数）。
    pub overlap: f64,
    /// 该小节全部参评重叠度的最大值（0–1，保留 2 位小数）。
    pub max_overlap: f64,
}

/// `frequency_clash.entries[]` 的一条。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FrequencyClashEntry {
    /// 小节号（1 起）。
    pub bar: u64,
    /// 频段下标（0–7，Sub → Air；Hz 区间见 `band_definitions_hz`）。
    pub band: u8,
    /// 最响的轨（该组重叠度最大那拍的胜者）。
    pub track_a: ClashTrackRef,
    /// 次响的轨（与 `track_a` 同拍同频段参评）。
    pub track_b: ClashTrackRef,
    /// 该组各拍重叠度的最大值（0–1，保留 2 位小数；1 = 两轨等能）。
    pub overlap: f64,
    /// 该组各拍重叠度的均值（0–1，保留 2 位小数）。
    pub mean_overlap: f64,
    /// 两轨在该组重叠度最大那拍的频段能量差距（dB，保留 1 位小数；只作参考，
    /// `overlap = 10^(-gap_db / 10)`，6 dB ↔ 0.25、3 dB ↔ 0.5）。
    pub gap_db: f64,
    /// 严重度分档（由 `overlap` 划：> 0.5 `"severe"`、0.25–0.5 `"moderate"`、
    /// < 0.25 `"mild"`）。
    pub severity: String,
    /// 该小节里这对轨在该频段参评的拍数。
    pub beats: u64,
}

/// `frequency_clash.entries[]` 里的一条轨引用。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClashTrackRef {
    /// 轨 id（`EntityId` 的规范字符串）。
    pub track_id: String,
    /// 轨名。
    pub track_name: String,
}

/// `song_meta`（设计稿 §8.2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SongMeta {
    /// 总小节数。
    pub total_bars: u64,
    /// 全曲时长（秒，保留 1 位小数）。
    pub duration_sec: f64,
    /// 基准速度（BPM，保留 1 位小数）。
    pub base_bpm: f64,
    /// 调号（如 `"D minor"`）。
    pub key_signature: String,
    /// 曲风档（Phase 2：`default` / `orchestral` / `electronic`，设计稿 §3.6；
    /// 方差自适应后的实际权重不进本 JSON，见 dsp 的 `effective_weights`）。
    pub profile: String,
}

/// `structural_summary`（设计稿 §8.2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StructuralSummary {
    /// 张力最高的小节号（`bar_series` 里 `tension` 最大那一行）。
    pub climax_bar: u64,
    /// 该小节的张力（保留 2 位小数）。
    pub climax_tension: f64,
    /// 全曲动态范围（`max(lufs_short) - min(lufs_short)`，单位 LU，保留 1 位小数）。
    pub dynamic_range_lu: f64,
    /// 自动异常诊断摘要（`provider` 侧已算好的条目，handler 只做映射，
    /// ⛔ 不在 MCP 里复制检测算法）。
    pub detected_anomalies: Vec<DetectedAnomaly>,
}

/// `detected_anomalies[]` 的一条（设计稿 §8.2）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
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
pub struct BarRow {
    /// 小节号（1 起）。
    pub bar: u64,
    /// 该拍在小节内的序号（`resolution: "beat"` 时才有，1 起；`"bar"` 时缺席）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beat: Option<u64>,
    /// 该行起始的物理秒数（保留 2 位小数）。
    pub time_sec: f64,
    /// 段落标签（如 `"Intro"`；无标记时为空串）。
    pub section: String,
    /// 综合情绪张力指数（设计稿 §3.2，保留 2 位小数）。
    pub tension: f64,
    /// 效价色相（冷负 / 暖正，保留 2 位小数）。
    pub valence_hue: f64,
    /// 短时响度（BS.1770 Short-Term，单位 LUFS，保留 1 位小数）。
    pub lufs_short: f64,
    /// 瞬时响度峰值（Momentary 最大值，单位 LUFS，保留 1 位小数）。
    pub lufs_momentary_max: f64,
    /// 谱面合成力度（归一化，保留 2 位小数）。
    pub score_dyn: f64,
    /// 期望带下沿（Phase 2，设计稿 §3.5）：该小节所属段落有期望等级时为带下沿，
    /// 无等级时缺席（`None` 不序列化）。张力单位，保留 2 位小数。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_lo: Option<f64>,
    /// 期望带上沿（Phase 2）：有期望等级时为带上沿，无等级时缺席。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_hi: Option<f64>,
    /// 实际张力相对期望带的偏离量（Phase 2）：带内或无等级时为 0.0，
    /// 带外为到最近边界的距离；超过 0.15 即进 `envelope_deviation` 异常。
    pub target_deviation: f64,
    /// 旋律和声组每拍触发数（保留 2 位小数）。
    pub density_pitched_onsets_per_beat: f64,
    /// 旋律和声组发声占空比（保留 2 位小数）。
    pub density_pitched_duty: f64,
    /// 打击组每拍触发数（保留 2 位小数）。
    pub density_perc_onsets_per_beat: f64,
    /// 8 频段倾斜补偿后能量（设计稿 §4.3，`+4.5 dB/oct`，单位 dB，保留 1 位小数）。
    pub bands_tilted_db: [f64; 8],
}

/// `compare_song_snapshots` 成功响应的 `data`（设计稿 §8.3，Phase 2）。
///
/// 两版快照都是 `get_song_overview` 的 `data`（`SongOverview`，schema 1.1）。
/// Diff 是逐点相减（Δ = B − A）：曲线列逐小节减、异常与重复按条目集合比对、
/// 结构摘要比高潮小节与动态范围。量化口径与 §8.2 同口径：归一化指标的差值
/// 保留 2 位小数，响度与频段能量的差值保留 1 位小数（dB）。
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
    /// 总时长变了（秒，保留 1 位小数）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_sec: Option<Change<f64>>,
    /// 基准速度变了（BPM，保留 1 位小数）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_bpm: Option<Change<f64>>,
    /// 调号变了。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_signature: Option<Change<String>>,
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
    /// 可比行里张力差值的最大绝对值（保留 2 位小数；无可比行时为 0.0）。
    pub max_abs_tension_delta: f64,
    /// 可比行里短时 LUFS 差值的最大绝对值（保留 1 位小数，单位 LU；无可比行时为 0.0）。
    pub max_abs_lufs_delta: f64,
    /// 可比行里 8 频段能量差值的最大绝对值（保留 1 位小数，单位 dB；无可比行时为 0.0）。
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
    /// 综合情绪张力差值（B − A，保留 2 位小数）。
    pub tension_delta: f64,
    /// 效价色相差值（B − A，保留 2 位小数）。
    pub valence_hue_delta: f64,
    /// 短时响度差值（B − A，保留 1 位小数，单位 LUFS）。
    pub lufs_short_delta: f64,
    /// 瞬时响度峰值差值（B − A，保留 1 位小数，单位 LUFS）。
    pub lufs_momentary_max_delta: f64,
    /// 谱面合成力度差值（B − A，保留 2 位小数）。
    pub score_dyn_delta: f64,
    /// 期望带下沿差值（B − A，保留 2 位小数；两版任一缺失时缺席）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_lo_delta: Option<f64>,
    /// 期望带下沿在 A / B 两侧是否存在（`[A, B]`）。`envelope_lo_delta=None`
    /// 既可能是“两侧都无带”也可能是“只有一侧有带”，本字段负责区分。
    pub envelope_lo_present: [bool; 2],
    /// 期望带上沿差值（B − A，保留 2 位小数；两版任一缺失时缺席）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_hi_delta: Option<f64>,
    /// 期望带上沿在 A / B 两侧是否存在（`[A, B]`）；与 `envelope_hi_delta`
    /// 合读才能区分“两侧都无带”与“只有一侧有带”。
    pub envelope_hi_present: [bool; 2],
    /// 期望带偏离量差值（B − A，保留 2 位小数）。
    pub target_deviation_delta: f64,
    /// 旋律和声组每拍触发数差值（B − A，保留 2 位小数）。
    pub density_pitched_onsets_per_beat_delta: f64,
    /// 旋律和声组发声占空比差值（B − A，保留 2 位小数）。
    pub density_pitched_duty_delta: f64,
    /// 打击组每拍触发数差值（B − A，保留 2 位小数）。
    pub density_perc_onsets_per_beat_delta: f64,
    /// 8 频段倾斜补偿后能量差值（B − A，顺序 Sub → Air，保留 1 位小数，单位 dB）。
    pub bands_tilted_db_delta: [f64; 8],
    /// 本行是否变了：任一差值取整后非 0、段落改名，或期望带存在性变化。
    pub changed: bool,
}

/// `SongOverviewDiff.repetition_changes`：自相似度摘要的变化。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RepetitionChanges {
    /// 机械指数差值（B − A，保留 2 位小数）。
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
    /// 高潮张力差值（B − A，保留 2 位小数）。
    pub climax_tension_delta: f64,
    /// 动态范围差值（B − A，保留 1 位小数，单位 LU）。
    pub dynamic_range_lu_delta: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools;

    #[test]
    fn every_covered_tool_is_registered_and_vice_versa() {
        for name in COVERED_TOOLS {
            assert!(
                tools::tool(name).is_some(),
                "`{name}` 声明了 outputSchema 但没在注册表里"
            );
            assert!(for_tool(name).is_some(), "`{name}` 必须有 schema");
        }
        // 反向：注册表里**有** schema 的工具必须全部出现在清单里（清单是唯一清单）。
        let mut with_schema: Vec<&str> = tools::TOOLS
            .iter()
            .filter(|spec| for_tool(spec.name).is_some())
            .map(|spec| spec.name)
            .collect();
        with_schema.sort_unstable();
        let mut covered = COVERED_TOOLS;
        covered.sort_unstable();
        assert_eq!(
            with_schema, covered,
            "outputSchema 清单与注册表必须双向一致"
        );
        assert_eq!(
            COVERED_TOOLS.len(),
            14,
            "广播面 = #176 五工具 ＋ 提案类 propose_section/set_macro ＋ \
             reject_proposal/redo/edit_automation（[MCP-TOOL-005] 扩面批） ＋ \
             open/save/close/query（T-FIX-1873 首屏四工具）"
        );
    }

    #[test]
    fn every_schema_is_an_object_shape_with_required_fields() {
        for name in COVERED_TOOLS {
            let schema = for_tool(name).expect("schema");
            assert_eq!(schema["type"], "object", "`{name}` 顶层必须是 object");
            assert_eq!(
                schema["x-yeban-validates"], VALIDATES,
                "`{name}` 必须声明校验层级（否则判据不知道该核哪一层）"
            );
            let required = schema["required"].as_array().expect("required");
            assert!(!required.is_empty(), "`{name}` 的 required 不得为空");
            assert!(
                !declared_fields(&schema).is_empty(),
                "`{name}` 必须声明 properties"
            );
            // `required` 必须是 `properties` 的子集（否则 schema 自相矛盾）。
            let properties = schema["properties"].as_object().expect("properties");
            for field in required {
                let field = field.as_str().expect("字段名是字符串");
                assert!(
                    properties.contains_key(field),
                    "`{name}` 的 required 字段 `{field}` 没有 properties 声明"
                );
            }
            // 每个 required 字段都必须有 type（否则校验器无从下手）。
            for (field, property) in properties {
                assert!(property.get("type").is_some(), "`{name}.{field}` 缺少 type");
            }
        }
    }

    #[test]
    fn the_validator_actually_rejects_broken_responses() {
        let schema = undo();
        let good = json!({
            // `ADR-0032`：`commitModel` 进了 required ⇒ 手写夹具必须带上，
            // 且取值与 `undo` 的真实自述一致（`direct`）。
            "commitModel": "direct",
            "undone": true,
            "requestedSteps": 1,
            "steps": 1,
            "undoneTotal": 1,
            "opKinds": ["SetTempo"],
            "branch": "main",
            "projectDigest": "abc",
            "cursorPersisted": false,
            "before": {
                "branch": "main", "branchPresent": true, "head": null, "commitCount": 0, "branchCount": 1,
                "undone": 0, "undoable": 0, "canUndo": false, "canRedo": false,
                "historyOps": 0, "historyEstimatedBytes": 0,
                "historyMaxCommits": 1024, "historyPrunedTotal": 0
            },
            "after": {
                "branch": "main", "branchPresent": true, "head": null, "commitCount": 0, "branchCount": 1,
                "undone": 1, "undoable": 1, "canUndo": true, "canRedo": false,
                "historyOps": 1, "historyEstimatedBytes": 0,
                "historyMaxCommits": 1024, "historyPrunedTotal": 0
            }
        });
        validate_complete(&schema, &good).expect("合法响应必须通过");

        // ① 少一个 required 字段。
        let mut missing = good.clone();
        missing
            .as_object_mut()
            .expect("对象")
            .remove("cursorPersisted");
        let violation = validate(&schema, &missing).expect_err("少 required 必须红");
        assert_eq!(violation.path, "$.cursorPersisted");

        // ② 类型不对（`undoneTotal` 声明 integer，给字符串）。
        let mut wrong = good.clone();
        wrong["undoneTotal"] = Value::from("1");
        let violation = validate(&schema, &wrong).expect_err("类型不对必须红");
        assert_eq!(violation.path, "$.undoneTotal");

        // ③ 顶层不是对象。
        let violation = validate(&schema, &json!([])).expect_err("数组必须红");
        assert_eq!(violation.path, "$");

        // ④ 声明的字段缺席（`validate_complete` 的那一条）：
        //    `yeban_query_engine_state.sends` 只在点名音轨时出现 ⇒ 不在 required 里。
        //    `session` / `engine` 必须**写全**（照 `domain::engine_state` 的
        //    `session_value` / `engine_value` 现读）：s29 起校验器递归进嵌套对象，
        //    旧的 `{}` 占位在"只看顶层"时代是安全的，现在是**假夹具**（run `41228291334` 就红在这里）。
        let engine_schema = query_engine_state();
        let without_sends = json!({
            "commitModel": "none",
            "session": {
                "playheadTicks": 0,
                "isPlaying": false,
                "transportState": "stopped",
                "ticksPerBeat": 960,
                "playheadBar": 0,
                "playheadBarOffsetTicks": 0,
                "taskCount": 0,
                "pluginPids": [],
                "openWindowCount": 0,
                "undoCursor": 0,
                "timecode": "001.01.000",
                "branch": "main",
                "branchPresent": true,
                "historyOps": 0,
                "historyEstimatedBytes": 0,
                "historyMaxCommits": 1024,
                "historyPrunedTotal": 0
            },
            "engine": {
                "sampleRate": 48_000,
                "sampleRateSource": "project.audio_config.sample_rate",
                "bufferFrames": null,
                "bufferSource": "unavailable",
                "mirrorPresent": false,
                "readingsRevision": 0,
                "sceneLaunchesApplied": null,
                "sceneLaunchesAppliedSource": "unavailable"
            },
            "track": null,
            // s35：`stateSources` 从裸 `{"type":"object"}` 收成十三键名册 ⇒ 这份夹具必须写全
            // （十三个值逐字取自 `domain::engine_state::snapshot` 里那段 `json!`）。
            "stateSources": {
                "playhead": "yeban_model::SessionRuntimeState",
                "sampleRate": "project.audio_config.sample_rate",
                "bufferFrames": "host injected EngineReadings mirror",
                "devices": "project.tracks[].devices",
                "inserts": "project.tracks[].devices (recognised against crate::effect_params)",
                "sends": "project.routing_graph.edges where kind == SendToAux",
                "undoCursor": "undo_session::UndoState::display().undoable (applied op count; same value as yeban_undo before.undoable) [#177]",
                "timecode": "BarGrid::timecode_at(session.playhead_ticks) — 与顶栏同一口径 (T-FIX-2005299)",
                "branch": "undo_session::UndoDisplay.branch — 无分支时为 null (T-FIX-2005299)",
                "branchPresent": "undo_session::UndoDisplay.branch_present — 图谱里是否真有该分支 (T-FIX-2005299)",
                "readingsRevision": "host injected EngineReadings mirror (monotonic)",
                "sceneLaunchesApplied": "host injected EngineStats::scene_launches_applied (None = this engine generation cannot read it)",
                "historyOps": "yeban_model::CommitGraph::history_stats().ops (T-FIX-2002225)",
                "historyEstimatedBytes": "yeban_model::CommitGraph::history_stats().estimated_bytes, shallow estimate (T-FIX-2002225)",
                "historyMaxCommits": "yeban_model::CommitGraph::history_stats().max_commits, 0 = unbounded (T-FIX-2002225)",
                "historyPrunedTotal": "yeban_model::CommitGraph::history_stats().pruned_total (T-FIX-2002225)"
            }
        });
        assert!(
            validate(&engine_schema, &without_sends).is_ok(),
            "sends 不是 required"
        );
        validate_complete(&engine_schema, &without_sends).expect_err("声明了就必须出现");
    }

    #[test]
    fn a_missing_schema_is_none_not_an_empty_object() {
        // ⛔ 不广播空 schema：`None` ⇒ `tools/list` 里**没有** outputSchema 这个键。
        assert!(for_tool("yeban_list_proposals").is_none());
        assert!(for_tool("yeban_launch_scene").is_none());
    }

    /// 递归必须真的进到**数组元素里面**，并把下标写进路径（s29 的核心判据）。
    ///
    /// 在此之前的校验器只核到"它是 object"，于是 `items` 里声明的 `code.enum`、逐键 `type`、
    /// 该层的 `required` **全是装饰**（台账 §22.16 的现读：`warnings` 声明了 `items` 而 `items`
    /// 里的东西一次都没被核对）。这条判据必须用**真实广播 schema** 的节点：
    /// 手造一份 schema 的话，即使校验器仍然不递归，它也照样绿 —— 那正是"假验证"。
    #[test]
    fn the_recursion_reaches_inside_array_items_and_indexes_the_path() {
        let warnings =
            for_tool("yeban_propose_section").expect("schema")["properties"]["warnings"].clone();

        // ① 元素内部的键类型：`knownParams` 声明为 string 数组 ⇒ 第 2 个元素是数字必须红。
        let violation = check_declared_field(
            &warnings,
            &json!([{"code": "unrecognisedEffectParam", "knownParams": ["cutoff", 5], "hint": "x"}]),
            "$.warnings",
        )
        .expect_err("knownParams 的元素不是字符串, 必须红");
        assert_eq!(
            violation.path, "$.warnings[0].knownParams[1]",
            "递归必须把两层下标都写进路径: {violation}"
        );

        // ② 元素那一层自己的 `required`：少 `hint` 必须红，红在带下标的元素路径上。
        let violation = check_declared_field(
            &warnings,
            &json!([{"code": "deviceOnSilentTrack", "trackId": "t1"}]),
            "$.warnings",
        )
        .expect_err("items 层的 required 缺席, 必须红");
        assert_eq!(violation.path, "$.warnings[0].hint", "{violation}");

        // ③ 正反两路：两条构造点的**真实形状**都必须过（只留反面判据会把假广播也验成绿）。
        check_declared_field(
            &warnings,
            &json!([
                {"code": "unrecognisedEffectParam", "deviceName": "EQ", "paramName": "cuttoff",
                 "knownParams": ["cutoff"], "hint": "引擎不认这个拼写"},
                {"code": "deviceOnSilentTrack", "trackId": "t1", "track": "Bass", "deviceId": "d1",
                 "deviceName": "Amp", "placements": 2, "soundingPlacements": 0, "notes": 0,
                 "triggeringNotes": 0, "hint": "该轨没有任何片段"}
            ]),
            "$.warnings",
        )
        .expect("两条构造点的真实形状必须通过");
    }

    /// T-FIX-647：第三条构造点（通道条遮挡预警）的**真实形状**也必须通过提案族自己的
    /// 广播 —— 提案侧与母带侧共用同一判定、同一形状，`code` 进了 `PROPOSAL_WARNING_CODES`
    /// 还不够，`severity` / `blocking` / `count` / `devices[]` 各键的类型声明也必须
    /// 与真实值对得上，否则广播会把自家响应拒掉。
    /// T-FIX-2005124：真实形状带 `nextStep`（可执行的 setParam 修正，目标指向来源
    /// 设备）—— `nextStep` 的类型声明必须与真实值对得上。
    #[test]
    fn the_strip_warning_shape_passes_the_proposal_broadcast() {
        let warnings =
            for_tool("yeban_edit_notes").expect("schema")["properties"]["warnings"].clone();
        check_declared_field(
            &warnings,
            &json!([{
                "code": "ignoredStripDevices", "severity": "warning", "blocking": false,
                "count": 1,
                "devices": [{"track": "Lead", "trackNode": "01J8ZR00000000000000000002",
                             "slot": 1, "device": "Compressor",
                             "deviceId": "01J8ZR00000000000000000051",
                             "ignoredParams": ["threshold_db", "ratio"]}],
                "hint": "本次渲染里有 1 台设备的通道条参数**没有被采纳**",
                "nextStep": {
                    "tool": "yeban_edit_notes",
                    "action": "把被忽略的通道条参数并进每轨首台被采纳的通道条来源设备",
                    "arguments": {"ops": [{"kind": "setParam", "lane": "DeviceParam",
                                            "trackId": "01J8ZR00000000000000000002",
                                            "slotIndex": 0, "paramName": "threshold_db",
                                            "value": -12.0}]},
                    "targets": [{"track": "Lead",
                                 "trackNode": "01J8ZR00000000000000000002",
                                 "sourceSlot": 0,
                                 "sourceDeviceId": "01J8ZR00000000000000000050",
                                 "paramName": "threshold_db", "value": -12.0,
                                 "locatable": true}]
                }
            }]),
            "$.warnings",
        )
        .expect("真实通道条遮挡预警必须通过提案广播");
    }

    /// T-FIX-2005124：同一条带 `nextStep` 的真实形状也必须通过母带自己的广播 ——
    /// 提案侧与母带侧共用同一判定、同一形状，两边的 `nextStep` 声明必须同时在，
    /// 否则其中一边会把自家响应拒掉。
    #[test]
    fn the_strip_warning_with_next_step_passes_the_render_broadcast() {
        let warnings =
            for_tool("yeban_render_master").expect("schema")["properties"]["warnings"].clone();
        check_declared_field(
            &warnings,
            &json!([{
                "code": "ignoredStripDevices", "severity": "warning", "blocking": false,
                "count": 1,
                "devices": [{"track": "Lead", "trackNode": "01J8ZR00000000000000000002",
                             "slot": 1, "device": "Compressor",
                             "deviceId": "01J8ZR00000000000000000051",
                             "ignoredParams": ["threshold_db", "ratio"]}],
                "hint": "本次渲染里有 1 台设备的通道条参数**没有被采纳**",
                "nextStep": {
                    "tool": "yeban_edit_notes",
                    "action": "把被忽略的通道条参数并进每轨首台被采纳的通道条来源设备",
                    "arguments": {"ops": [{"kind": "setParam", "lane": "DeviceParam",
                                            "trackId": "01J8ZR00000000000000000002",
                                            "slotIndex": 0, "paramName": "threshold_db",
                                            "value": -12.0}]},
                    "targets": [{"track": "Lead",
                                 "trackNode": "01J8ZR00000000000000000002",
                                 "sourceSlot": 0,
                                 "sourceDeviceId": "01J8ZR00000000000000000050",
                                 "paramName": "threshold_db", "value": -12.0,
                                 "locatable": true}]
                }
            }]),
            "$.warnings",
        )
        .expect("带 nextStep 的真实通道条遮挡预警必须通过母带广播");
    }

    /// T-FIX-827：同名片段预警的**真实形状**也必须通过提案族自己的广播 ——
    /// `code` 进了 `PROPOSAL_WARNING_CODES` 还不够，`clipName` / `clipId` /
    /// `sameNameClipIds[]` 各键的类型声明也必须与真实值对得上，否则广播会把
    /// 自家响应拒掉。
    #[test]
    fn the_same_name_clip_warning_shape_passes_the_proposal_broadcast() {
        let warnings =
            for_tool("yeban_edit_notes").expect("schema")["properties"]["warnings"].clone();
        check_declared_field(
            &warnings,
            &json!([{
                "code": "sameNameClipExists", "clipName": "Chords",
                "clipId": "01J8ZR00000000000000000002",
                "sameNameClipIds": ["01J8ZR00000000000000000001"],
                "hint": "片段池里已有同名片段"
            }]),
            "$.warnings",
        )
        .expect("真实同名片段预警必须通过提案广播");
    }

    /// 越名册的 `warnings[].code` 必须被**自己广播的 schema** 拒掉（逐工具子集，s29）。
    #[test]
    fn a_warning_code_outside_the_broadcast_subset_is_rejected() {
        // 提案族三个广播工具：母带那两枚对它们是越界。
        for tool in [
            "yeban_propose_section",
            "yeban_edit_notes",
            "yeban_set_macro",
        ] {
            for code in ["exportClipping", "silentSources", "sfzSamplesUnreadable"] {
                let violation =
                    broadcast_warning_check(tool, &json!([{"code": code, "hint": "x"}]))
                        .err()
                        .unwrap_or_else(|| panic!("`{tool}` 广播了子集, 越界的 `{code}` 必须红"));
                assert_eq!(
                    violation.path, "$.warnings[0].code",
                    "`{tool}` / `{code}`: {violation}"
                );
            }
        }
        // 母带反过来：提案族那两枚对它是越界。
        for code in ["deviceOnSilentTrack", "unrecognisedEffectParam"] {
            let violation = broadcast_warning_check(
                "yeban_render_master",
                &json!([{"code": code, "hint": "x"}]),
            )
            .err()
            .unwrap_or_else(|| panic!("render_master 广播了母带子集, 提案族的 `{code}` 必须红"));
            assert_eq!(
                violation.path, "$.warnings[0].code",
                "`{code}`: {violation}"
            );
        }
    }

    /// 广播的子集 ↔ 契约名册（`definitions.WarningCode.enum`）的对账。
    ///
    /// 与 `scripts/guards/check_warning_codes.py` 的分工：那条守卫核"**实现侧构造点** == 契约 enum"
    /// （集合相等），这一条核"**广播侧声明** ⊆ 契约 enum"再加逐工具子集不许退化。
    /// 两边合起来才把"名册"钉成一件事：契约、实现、`tools/list` 三处不可能各说一套。
    #[test]
    fn the_broadcast_warning_subsets_match_the_measured_call_chain() {
        let contract_raw = include_str!("../../../schemas/mcp-tools.schema.json");
        let contract_value: Value =
            serde_json::from_str(contract_raw).expect("契约必须是合法 JSON");
        let contract: std::collections::BTreeSet<String> =
            contract_value["definitions"]["WarningCode"]["enum"]
                .as_array()
                .expect("契约必须有 WarningCode.enum")
                .iter()
                .map(|code| code.as_str().expect("code 是字符串").to_owned())
                .collect();
        assert_eq!(contract.len(), 19, "契约名册现读 19 枚: {contract:?}");

        let broadcast = |tool: &str| -> std::collections::BTreeSet<String> {
            let schema = for_tool(tool).expect("schema");
            let enum_value =
                &schema["properties"]["warnings"]["items"]["properties"]["code"]["enum"];
            enum_value
                .as_array()
                .unwrap_or_else(|| panic!("`{tool}` 广播的 warnings[].code 必须带 enum"))
                .iter()
                .map(|code| code.as_str().expect("code 是字符串").to_owned())
                .collect()
        };

        let proposal: std::collections::BTreeSet<String> = PROPOSAL_WARNING_CODES
            .iter()
            .map(|code| (*code).to_owned())
            .collect();
        let render: std::collections::BTreeSet<String> = RENDER_WARNING_CODES
            .iter()
            .map(|code| (*code).to_owned())
            .collect();
        for tool in [
            "yeban_propose_section",
            "yeban_edit_notes",
            "yeban_set_macro",
        ] {
            assert_eq!(
                broadcast(tool),
                proposal,
                "`{tool}` 的子集必须逐字等于提案族名册"
            );
        }
        assert_eq!(
            broadcast("yeban_render_master"),
            render,
            "母带的子集必须逐字等于渲染族名册"
        );

        // 广播侧不得发明契约之外的拼写。
        let mut all: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for tool in COVERED_TOOLS {
            let schema = for_tool(tool).expect("schema");
            if schema["properties"]["warnings"]["items"]["properties"]["code"]["enum"]
                == Value::Null
            {
                continue;
            }
            all.extend(broadcast(tool));
        }
        let invented: Vec<String> = all.difference(&contract).cloned().collect();
        assert!(
            invented.is_empty(),
            "广播侧发明了契约外的 code: {invented:?}"
        );

        // `sfzSamplesUnreadable`、`sfzCcGatedSilence`、`sfzSampleBudgetTruncated`、
        // `sfzParserWarning` 与 `peakAboveFullScale`
        // **故意**不在任何子集里：前四枚只出自 SFZ 装载一族扩展工具，而扩展工具
        // 不广播 outputSchema；后者只出自 `yeban_export_stems` 的逐轨
        // `peakWarning`（`StemRow` 内嵌键），不在顶层 `warnings[]` 里，而
        // `export_stems` 不在 [`COVERED_TOOLS`] 之列。
        // 这一条把那句话钉成读数：契约与广播的差集必须**恰好**是这五枚。
        let unbroadcast: Vec<String> = contract.difference(&all).cloned().collect();
        assert_eq!(
            unbroadcast,
            [
                "peakAboveFullScale".to_owned(),
                "sfzCcGatedSilence".to_owned(),
                "sfzParserWarning".to_owned(),
                "sfzSampleBudgetTruncated".to_owned(),
                "sfzSamplesUnreadable".to_owned()
            ],
            "契约里不该被广播的 code 必须是 peakAboveFullScale、sfzCcGatedSilence、sfzParserWarning、sfzSampleBudgetTruncated 与 sfzSamplesUnreadable（其余十四枚都必须广播）"
        );
    }

    /// 用某工具**广播的** `warnings` 节点核一批警告（判据共用的小入口，走真实递归路径）。
    fn broadcast_warning_check(tool: &str, warnings: &Value) -> Result<(), Violation> {
        let schema = for_tool(tool).expect("schema")["properties"]["warnings"].clone();
        check_declared_field(&schema, warnings, "$.warnings")
    }

    /// s30 判据一（接线）：三处**曾经是裸 `{"type":"object"}`** 的槽位，广播出去的 `items`
    /// 必须**逐字等于**各自的名册函数；第四处 `proposal_detail.ops` 则**必须保持弱声明**
    /// （台账 §22.20/§22.22：那一处缺的不是勇气，是 `Op` 的逐变体载荷名册 ——
    /// 外部标签枚举的元素**键名本身随变体变**，写并集就是假广播）。
    ///
    /// 三个数（`4`／`8`／`15`＋内层 `19`）是各拼装点的现读键数，写死在这里当**防掏空下界**：
    /// 谁把名册删短，这条就红，⛔ 不会只剩"schema 里有这个键"这种空话。
    #[test]
    fn the_three_item_slots_delegate_to_their_rosters_while_ops_stays_weak() {
        let cases = [
            (
                "yeban_edit_automation 的 lane.points",
                edit_automation()["properties"]["lane"]["properties"]["points"]["items"].clone(),
                automation_point_items(),
                4,
            ),
            (
                "yeban_query_engine_state 的 sends",
                query_engine_state()["properties"]["sends"]["items"].clone(),
                send_edge_items(),
                8,
            ),
            (
                "yeban_render_master 的 sources",
                render_master()["properties"]["sources"]["items"].clone(),
                source_items(),
                15,
            ),
        ];
        for (label, published, roster, keys) in cases {
            assert_eq!(
                published, roster,
                "`{label}` 广播的 items 必须与名册函数逐字相同"
            );
            let required = published["required"]
                .as_array()
                .expect("required 必须是数组");
            assert_eq!(required.len(), keys, "`{label}` 的键数（防掏空下界）");
            assert_eq!(
                published["properties"]
                    .as_object()
                    .expect("properties 必须是对象")
                    .len(),
                keys,
                "`{label}` 的声明键数必须与 required 同数（恒发键 ⇒ 两者不该差一）"
            );
        }

        // 内层 sampler 那一层也要有数（22 键，⛔ 一个都可空不了）。
        let sampler = source_items()["properties"]["sampler"].clone();
        assert_eq!(sampler["type"], json!(["object", "null"]));
        assert_eq!(
            sampler["required"].as_array().expect("required").len(),
            22,
            "sampler 层的键数（现读 `SamplerReport::to_value`）"
        );

        // 第四处**保持弱**：这一条不是自我确认，是把"为什么不做"钉成读数 ——
        // 一旦有人没做变体名册就往 `ops` 里塞并集 properties，这条会指出该先做什么。
        let ops = proposal_detail_schema()["properties"]["ops"]["items"].clone();
        assert_eq!(ops, json!({"type": "object"}), "ops 仍应是弱声明");
        assert!(
            automation_point_items()["properties"]["curve"]["enum"].is_array(),
            "四处里只有 curve 的词表是封闭的 ⇒ 只有它上了 enum"
        );
    }

    /// s30 判据二（牙齿）：三份名册**真的会拒**——少键／错型／越词表／嵌套空占位都要红，
    /// 而**可空那三处**（`value`／`gainDb`／`sampler` 与两个 `*Name`）给 `null` 必须放行。
    /// 每条都带**路径断言**：`Violation.path` 指的是哪个键，才算"点名"而不是"整体红"。
    #[test]
    fn the_new_item_rosters_reject_broken_elements_and_accept_the_nullable_ones() {
        // 三份合法元素：键集逐字取自拼装点（值不重要，形状重要）。
        let point = json!({"id": "01ABC", "tick": 0, "value": 0.5, "curve": "Linear"});
        let send = json!({
            "edgeId": "01EDGE",
            "kind": "SendToAux",
            "sourceNode": "01SRC",
            "sourceName": "Lead",
            "destinationNode": "01DST",
            "destinationName": "Aux",
            "gainDb": -12.0,
            "gainSource": "project.routing_graph.edges[].gain_db (null = 单位增益)"
        });
        let sampler = json!({
            "path": "/tmp/a.sfz",
            "resolvedPath": "/tmp/a.sfz",
            "regions": 1,
            "silentRegionCount": 0,
            "ccGateCensus": {"silentAtDefaultCc": 0, "byGate": 0, "byAmplitude": 0, "ccNumbers": []},
            "notes": 4,
            "notesUnmatched": 0,
            "notesUsingFileSample": 4,
            "notesWithoutSample": 0,
            "notesUsingBuiltinSilence": 0,
            "notesLooping": 0,
            "sampleSources": ["drum.kick.wav"],
            "sampleFailures": [],
            "sampleFramesLoaded": 48_000,
            "sampleReadsTruncated": false,
            "regionsWithEnvelope": 0,
            "decodedSamples": 1,
            "missingSamplePaths": [],
            "notLoadedSamplePaths": [],
            "unreadable": {"notFound": 0, "unsupported": 0, "other": 0},
            "voiceSteals": 0,
            "label": "sfz(tracks=1 regions=1 samples=1 silent=0 missing=[] not_loaded=[] escaped=[] unreadable(not_found=0,unsupported=0,other=0,escape=0))"
        });
        let mut source = json!({
            "node": "01NODE",
            "track": "Lead",
            "kind": "audio",
            "audible": true,
            "notes": 4,
            "audioClips": 0,
            "audioClipsUnrendered": 0,
            "audioClipsGated": 0,
            "notesSilenced": 0,
            "notesRatcheted": 0,
            "ratchetPulses": 0,
            "endTick": 1920,
            "peak": 0.9,
            "peakDbfs": -0.9
        });
        source["sampler"] = sampler.clone();

        // ① 三份合法元素必须先过（否则后面的红都可能只是"整份都不合法"）。
        for (label, schema, element) in [
            ("point", &automation_point_items(), &point),
            ("send", &send_edge_items(), &send),
            ("source", &source_items(), &source),
        ] {
            validate(schema, element)
                .unwrap_or_else(|violation| panic!("合法 `{label}` 元素必须通过: {violation}"));
        }

        // ② 少一个 required 键 ⇒ 红在该键的路径上。
        let mut missing = point.clone();
        missing.as_object_mut().expect("对象").remove("curve");
        assert_eq!(
            validate(&automation_point_items(), &missing)
                .expect_err("curve 是 required")
                .path,
            "$.curve"
        );

        // ③ 越词表 ⇒ 红（这条同时证明 `enum` 在**递归层**里也真的被执行）。
        let mut invented = point.clone();
        invented["curve"] = Value::from("Sine");
        let violation =
            validate(&automation_point_items(), &invented).expect_err("词表外的 curve 拼写必须红");
        assert_eq!(violation.path, "$.curve");

        // ④ 错型 ⇒ 红在对应键。
        let mut wrong = send.clone();
        wrong["gainDb"] = Value::from("-12");
        assert_eq!(
            validate(&send_edge_items(), &wrong)
                .expect_err("gainDb 是数字或 null，不是字符串")
                .path,
            "$.gainDb"
        );

        // ⑤ 递归到**第三层**：`sampler` 给空对象 ⇒ 红在 sampler 内部，⛔ 不是红在 `$.sampler`。
        let mut shallow = source.clone();
        shallow["sampler"] = json!({});
        let violation = validate(&source_items(), &shallow)
            .expect_err("sampler 的 required 必须被核对（s29 的递归）");
        assert!(
            violation.path.starts_with("$.sampler."),
            "路径必须点到 sampler 里面的键: {}",
            violation.path
        );

        // ⑥ 字符串数组的元素也要被核（`items` 递归的第二种形态）。
        let mut strings = source.clone();
        strings["sampler"]["sampleSources"] = json!([42]);
        assert_eq!(
            validate(&source_items(), &strings)
                .expect_err("sampleSources 的元素必须是字符串")
                .path,
            "$.sampler.sampleSources[0]"
        );

        // ⑦ 可空那几处给 `null` 必须**放行**（这是诚实声明的意义：拒绝真实形态就是假广播）。
        let mut nulls = point.clone();
        nulls["value"] = Value::Null;
        validate(&automation_point_items(), &nulls).expect("非有限 f32 序列化成 null ⇒ 必须放行");
        let mut nulls = send.clone();
        nulls["gainDb"] = Value::Null;
        nulls["sourceName"] = Value::Null;
        nulls["destinationName"] = Value::Null;
        validate(&send_edge_items(), &nulls).expect("单位增益与查不到的显示名都是常态");
        let mut nulls = source.clone();
        nulls["sampler"] = Value::Null;
        nulls["peakDbfs"] = Value::Null;
        validate(&source_items(), &nulls).expect("这条轨没绑采样器是常态");

        // ⑧ 反向：把弱声明时期的形态（缺键的元素）拿来，现在必须红 —— 这条是"本片真的收紧了"的证据。
        let mut bare = source.clone();
        bare.as_object_mut().expect("对象").remove("ratchetPulses");
        assert_eq!(
            validate(&source_items(), &bare)
                .expect_err("s30 之前裸 items 放行一切，现在必须点名")
                .path,
            "$.ratchetPulses"
        );
    }

    /// s30 判据三（防漂移）：`curve` 的词表**不是手抄**——拿生产者函数
    /// `domain::automation::curve_name` 逐变体对账；模型侧那套名字与纯层的对齐另有
    /// 常驻判据 `every_name_table_agrees_with_the_model_enum`，本条补的是 **schema ↔ 生产者** 这一环。
    #[test]
    fn the_point_curve_roster_matches_what_the_producer_emits() {
        let emitted: Vec<&str> = [
            yeban_model::CurveType::Linear,
            yeban_model::CurveType::Exponential,
            yeban_model::CurveType::Logarithmic,
            yeban_model::CurveType::SCurve,
        ]
        .iter()
        .map(|curve| crate::domain::automation::curve_name(*curve))
        .collect();
        let mut produced = emitted;
        produced.sort_unstable();
        // 先落成 `let` 绑定：`automation_point_items()` 返回的 `Value` 若留在表达式里，
        // 下面借它的 `["enum"]` 数组就撞上 E0716（临时值在语句末释放，run `41237535235` 实测）。
        let items = automation_point_items();
        let mut published: Vec<&str> = items["properties"]["curve"]["enum"]
            .as_array()
            .expect("enum 必须是数组")
            .iter()
            .map(|value| value.as_str().expect("enum 的元素必须是字符串"))
            .collect();
        published.sort_unstable();
        assert_eq!(
            published, produced,
            "广播的 curve 词表必须与生产者 curve_name 的逐变体输出同集"
        );
    }

    /// s31 判据一（接线 + 防掏空）：`yeban_render_master` 的**十一处**曾经裸声明的槽位，
    /// 广播出去的必须**逐字等于**各自的名册函数，且每处的键数与拼装点现读数**一字不差**。
    ///
    /// 十一处 = 十处 `{"type":"object"}` 属性槽 ＋ `contributions`（它原来**连 `items` 都没有**，
    /// 比裸对象更弱）。每处两个数（`required` 与 `properties` 的长度）写死在这里：
    /// 谁把名册删短就红，⛔ 不会退化成"schema 里有这个键"这种空话。
    /// 内层再数三个（`audio.resampler` 3／`audio.bitExactness` 2／`audio.assets[]` 17）——
    /// 这三个数是本轮**自己数**的（台账 §22.30 那条教训：抄来的计数错过两次）。
    #[test]
    fn the_eleven_render_master_slots_delegate_to_their_rosters() {
        let schema = render_master();
        let cases: [(&str, Value, usize); 11] = [
            ("request", render_request_roster(), 18),
            ("probability", probability_roster(), 5),
            ("ratchet", ratchet_roster(), 8),
            ("audio", audio_roster(), 9),
            ("peak", peak_roster(), 8),
            ("normalize", normalize_roster(), 5),
            ("loudness", loudness_roster(), 19),
            ("bwf", bwf_roster(), 6),
            ("midiSource", midi_source_roster(), 7),
            (
                "contributions",
                json!({"type": "array", "items": contribution_items()}),
                5,
            ),
            ("contributionsBasis", contributions_basis_roster(), 8),
        ];
        for (slot, expected, keys) in cases {
            let published = schema["properties"][slot].clone();
            assert_eq!(published, expected, "`{slot}` 广播的必须与名册函数逐字相同");
            assert_ne!(
                published,
                json!({"type": "object"}),
                "`{slot}` 不得退回裸对象声明"
            );
            if slot == "contributions" {
                // 这一处是数组槽：核 `items` 的键数，⛔ 不是核它自己的 `required`。
                let items = published["items"]
                    .as_object()
                    .unwrap_or_else(|| panic!("`{slot}` 的 items 必须是对象名册"));
                assert_eq!(items["required"].as_array().expect("required").len(), keys);
                assert_eq!(
                    items["properties"].as_object().expect("properties").len(),
                    keys
                );
                continue;
            }
            let required = published["required"]
                .as_array()
                .unwrap_or_else(|| panic!("`{slot}` 的 required 必须是数组（十一处全是恒发键）"));
            assert_eq!(required.len(), keys, "`{slot}` 的键数（防掏空下界）");
            assert_eq!(
                published["properties"]
                    .as_object()
                    .expect("properties 必须是对象")
                    .len(),
                keys,
                "`{slot}` 的声明键数必须与 required 同数（恒发键 ⇒ 两者不该差一）"
            );
        }

        // 内层三处（同样写死现读数）。先 `let` 绑定再借：见 `run 41237535235` 的 E0716。
        let audio = audio_roster();
        for (inner, keys) in [("resampler", 3usize), ("bitExactness", 2usize)] {
            let node = audio["properties"][inner].clone();
            assert_eq!(
                node["required"]
                    .as_array()
                    .expect("内层必须有 required")
                    .len(),
                keys,
                "`audio.{inner}` 的键数"
            );
        }
        let assets = audio["properties"]["assets"].clone();
        assert_eq!(assets["type"], json!("array"));
        assert_eq!(
            assets["items"]["required"]
                .as_array()
                .expect("assets[] 必须有逐键名册")
                .len(),
            17,
            "`audio.assets[]` 的键数（现读 `AudioAssetReport::to_value`）"
        );
    }

    /// s31 判据二（牙齿）：十一份名册**真的会拒**。少键、错型、越词表、旗标翻假都要红在
    /// **那个键的路径**上；而 `null` 是真实形态的（`request.path`、`loudness.measuredIntegratedLufs`、
    /// `normalize.note`、`contributions[].deltaRmsDbfs`）必须**放行** —— 拒绝真实形态就是假广播。
    /// 第三层也要红在第三层（`audio.resampler.method`），这是 s29 那条递归在本批的复用。
    #[test]
    fn the_render_rosters_reject_broken_values_and_accept_the_nullable_ones() {
        let request = json!({
            "format": "wav", "sampleRate": 48_000, "normalize": true,
            "frames": null, "durationSeconds": 30.0, "framesSource": "durationSeconds",
            "startTick": null, "endTick": null,
            "targetLufs": -14.0, "masteringClipper": null, "targetToleranceLu": 0.5, "truePeakCeilingDbtp": -1.0, "path": null,
            "pathRule": "<工程文件 stem>.master.<format>, 与工程同目录",
            "bitDepth": 24, "channels": 2, "contributions": false, "threads": null
        });
        let asset = json!({
            "hash": "0".repeat(64), "bytesPresent": true, "declaredInIndex": true,
            "container": "wav", "pcmFormat": "S16", "sourceChannels": 2,
            "sourceSampleRate": 44_100, "sourceFrames": 48_000, "targetSampleRate": 48_000,
            "resampled": true, "channelLayout": "stereo",
            "encoderDelayFrames": null, "encoderPaddingFrames": null,
            "trimmedFrames": 0, "renderedFrames": 48_000, "bytes": 192_044, "clips": 1
        });
        let audio = json!({
            "wired": true, "clipsRendered": 1, "clipsUnrendered": 0, "assetsReferenced": 1,
            "assets": [asset.clone()],
            "supported": "…", "unsupported": "…",
            "resampler": {"method": "…", "specId": "ARCH-DSP-002", "adr": "ADR-0001 D26"},
            "bitExactness": {"identityRate": "…", "resampled": "…"}
        });
        let peak = json!({
            "before": 0.9, "after": 1.0, "target": 1.0,
            "unit": "full-scale (线性幅度; 1.0 = 0 dBFS, 不是 dB)",
            "semantics": "…", "domain": "TPDF 抖动 / 24-bit 量化之前的浮点母带",
            "truePeakDbtp": -0.3, "truePeakOversampling": 16
        });
        let loudness = json!({
            "targetLufs": -14.0, "toleranceLu": 0.5, "measuredIntegratedLufs": -14.1,
            "deltaLu": -0.1, "verdict": "pass", "measured": true, "measurementNote": null,
            "appliedGainDb": 0.1, "gainBound": "loudnessTarget", "beforeGainLufs": -14.2,
            "truePeakCeilingDbtp": -1.0, "masteringClipper": null, "crestReductionDb": 0.0,
            // T-FIX-49：这两键恒发（目标不可达时 `reachability` 非空）。
            "reachableIntegratedLufs": -13.0,
            "reachability": {
                "targetLufs": -8.0, "reachableIntegratedLufs": -10.93, "shortfallDb": 2.93,
                "cause": "clipperDryBypass", "clipperMix": 0.4, "truePeakCeilingDbtp": -1.0,
                "message": "…", "remedies": ["把 masteringClipper.mix 设为 1", "把 targetLufs 降到 −10.9 LUFS 或更低"]
            },
            "algorithm": "ITU-R BS.1770-4", "implementation": "yeban-dsp::loudness::GatedLoudness",
            "specId": "ARCH-UI-002", "specSilentOnTolerance": true
        });
        let normalize = json!({
            "requested": true, "applied": true, "target": 1.0,
            "domain": "抖动/量化之前的浮点母带", "note": null
        });
        let probability = json!({
            "decision": "MidiNote::triggers(project.rng_seed)", "specId": "MODEL-AST-005",
            "adr": "ADR-0001 (ARCH-DET-001)", "notesSilenced": 0, "rngSeed": 0
        });
        let ratchet = json!({
            "grid": "step = …", "specId": "MODEL-AST-005", "engineParity": "…",
            "ruling": "…", "minPerNote": 1, "notesExpanded": 0, "pulses": 0, "maxPerNote": 16
        });
        let bwf = json!({
            "originator": "Yeban DAW", "originatorReference": "YEBAN 0.4.0",
            "originationDate": "2026-10-31", "originationTime": "22:41:07",
            "codingHistory": "bext", "loudness": "unknown (bext v2 哨兵)"
        });
        let midi_source = json!({
            "kind": "engine-instrument", "label": "yeban-engine SynthEngine（引擎音色）",
            "engineTimbre": true, "adr": "ADR-0011", "engine": "…", "note": "…",
            "appliesTo": "sources[].kind == \"engine-instrument\""
        });
        let contribution = json!({
            "trackId": "01ABC", "name": "Lead", "alreadyMuted": false,
            "deltaRmsDbfs": -3.5, "deltaPeakDbfs": null
        });
        let basis = json!({
            "method": "…", "metric": "…", "domain": "解码后的 24-bit PCM 负载",
            "normalize": false, "frames": 1_440_000, "renders": 3,
            "nullMeans": "…", "doesNotProve": "这条轨在音乐上该不该被听见"
        });
        let basis_unnormalized = basis.clone();

        // ① 十二份合法形状必须先过（否则后面的红可能只是"整份都不合法"）。
        let legal: [(&str, Value, Value); 12] = [
            ("request", render_request_roster(), request.clone()),
            ("probability", probability_roster(), probability.clone()),
            ("ratchet", ratchet_roster(), ratchet.clone()),
            ("audio", audio_roster(), audio.clone()),
            ("audio.assets[0]", audio_asset_items(), asset.clone()),
            ("peak", peak_roster(), peak.clone()),
            ("normalize", normalize_roster(), normalize.clone()),
            ("loudness", loudness_roster(), loudness.clone()),
            ("bwf", bwf_roster(), bwf.clone()),
            ("midiSource", midi_source_roster(), midi_source.clone()),
            (
                "contributions[0]",
                contribution_items(),
                contribution.clone(),
            ),
            (
                "contributionsBasis",
                contributions_basis_roster(),
                basis.clone(),
            ),
        ];
        for (label, schema, element) in &legal {
            validate(schema, element)
                .unwrap_or_else(|violation| panic!("合法的 `{label}` 形状必须通过: {violation}"));
        }

        // ② 少一个 required 键 ⇒ 红在那个键（这十二条一起证明"名册不是只有 type"）。
        // 键名逐条取自各自拼装点，⛔ 不重复①已经证明"整份合法"的那一步。
        for (label, schema, element, key) in [
            (
                "request",
                render_request_roster(),
                request.clone(),
                "format",
            ),
            ("probability", probability_roster(), probability, "rngSeed"),
            ("ratchet", ratchet_roster(), ratchet, "maxPerNote"),
            ("audio", audio_roster(), audio.clone(), "bitExactness"),
            ("audio.assets[0]", audio_asset_items(), asset, "hash"),
            ("peak", peak_roster(), peak.clone(), "semantics"),
            (
                "normalize",
                normalize_roster(),
                normalize.clone(),
                "applied",
            ),
            ("loudness", loudness_roster(), loudness.clone(), "verdict"),
            ("bwf", bwf_roster(), bwf, "codingHistory"),
            ("midiSource", midi_source_roster(), midi_source, "appliesTo"),
            (
                "contributions[0]",
                contribution_items(),
                contribution.clone(),
                "trackId",
            ),
            (
                "contributionsBasis",
                contributions_basis_roster(),
                basis,
                "doesNotProve",
            ),
        ] {
            let mut broken = element;
            broken.as_object_mut().expect("元素必须是对象").remove(key);
            assert_eq!(
                validate(&schema, &broken)
                    .expect_err(&format!("`{label}` 的 `{key}` 是 required"))
                    .path,
                format!("$.{key}"),
                "`{label}` 少 `{key}` 必须红在该键"
            );
        }

        // ③ 旗标翻假 ⇒ 红（`const` 在本批的四条）。
        let mut unwired = audio.clone();
        unwired["wired"] = Value::from(false);
        assert_eq!(
            validate(&audio_roster(), &unwired)
                .expect_err("wired 的 const 必须被执行")
                .path,
            "$.wired"
        );
        let mut louder = loudness.clone();
        louder["specSilentOnTolerance"] = Value::from(false);
        assert_eq!(
            validate(&loudness_roster(), &louder)
                .expect_err("const true 翻了必须红")
                .path,
            "$.specSilentOnTolerance"
        );
        let mut up = peak.clone();
        up["truePeakOversampling"] = Value::from(8);
        assert_eq!(
            validate(&peak_roster(), &up)
                .expect_err("过采样率写死 16，给 8 必须红")
                .path,
            "$.truePeakOversampling"
        );
        let mut normalized = basis_unnormalized;
        normalized["normalize"] = Value::from(true);
        assert_eq!(
            validate(&contributions_basis_roster(), &normalized)
                .expect_err("贡献口径是**未归一化**母带，翻 true 必须红")
                .path,
            "$.normalize"
        );

        // ④ 越词表 ⇒ 红（`verdict` 与 `gainBound` 是本批两张封闭词表）。
        let mut invented = loudness.clone();
        invented["verdict"] = Value::from("nearly");
        assert_eq!(
            validate(&loudness_roster(), &invented)
                .expect_err("词表外的 verdict 拼写必须红")
                .path,
            "$.verdict"
        );
        let mut invented = loudness.clone();
        invented["gainBound"] = Value::from("everything");
        assert_eq!(
            validate(&loudness_roster(), &invented)
                .expect_err("词表外的 gainBound 拼写必须红")
                .path,
            "$.gainBound"
        );

        // ⑤ 错型 ⇒ 红在对应键（`integer` 与 `number` 分开这条，在嵌套层同样生效）。
        let mut stringy = request.clone();
        stringy["sampleRate"] = Value::from("48000");
        assert_eq!(
            validate(&render_request_roster(), &stringy)
                .expect_err("sampleRate 是整数不是字符串")
                .path,
            "$.sampleRate"
        );
        let mut floaty = request.clone();
        floaty["frames"] = Value::from(30.5);
        assert_eq!(
            validate(&render_request_roster(), &floaty)
                .expect_err("frames 声明 integer ⇒ 小数必须红")
                .path,
            "$.frames"
        );

        // ⑥ 递归到**第三层**：`audio.resampler` 给空对象 ⇒ 红在 resampler 里面，⛔ 不是 `$.resampler`。
        let mut shallow = audio.clone();
        shallow["resampler"] = json!({});
        let violation = validate(&audio_roster(), &shallow)
            .expect_err("内层名册的 required 必须被核对（s29 的递归）");
        assert!(
            violation.path.starts_with("$.resampler."),
            "路径必须点到 resampler 里面的键: {}",
            violation.path
        );
        let mut strings = audio.clone();
        strings["assets"] = json!([42]);
        assert_eq!(
            validate(&audio_roster(), &strings)
                .expect_err("assets 的元素必须是对象名册")
                .path,
            "$.assets[0]"
        );

        // ⑦ `null` 是真实形态的那几处必须**放行**（默认路径：没给 path / 没给 targetLufs /
        // 全零信号 / 这条轨没留下变化）。
        let mut nulls = request.clone();
        nulls["path"] = Value::Null;
        nulls["durationSeconds"] = Value::Null;
        nulls["targetLufs"] = Value::Null;
        nulls["targetToleranceLu"] = Value::Null;
        nulls["truePeakCeilingDbtp"] = Value::Null;
        nulls["threads"] = Value::Null;
        validate(&render_request_roster(), &nulls)
            .expect("默认请求的 null 都是常态 (含 startTick / endTick 的缺省 null)");
        let mut nulls = loudness.clone();
        nulls["measuredIntegratedLufs"] = Value::Null;
        nulls["deltaLu"] = Value::Null;
        nulls["appliedGainDb"] = Value::Null;
        nulls["gainBound"] = Value::Null;
        nulls["beforeGainLufs"] = Value::Null;
        nulls["truePeakCeilingDbtp"] = Value::Null;
        nulls["measurementNote"] = Value::from("纯静音母带: 门限积分的读数为负无穷, 不是 0 LUFS");
        validate(&loudness_roster(), &nulls)
            .expect("测不出读数 ⇒ 读数 null、施加四键 null，加一句原因");
        let mut nulls = normalize.clone();
        nulls["note"] = Value::Null;
        validate(&normalize_roster(), &nulls).expect("没有备注时 note 就是 null");
        let mut nulls = contribution.clone();
        nulls["deltaRmsDbfs"] = Value::Null;
        validate(&contribution_items(), &nulls).expect("这条轨没留下变化是常态");
        let mut nulls = peak.clone();
        nulls["truePeakDbtp"] = Value::Null;
        validate(&peak_roster(), &nulls).expect("非有限 f32 序列化成 null ⇒ 必须放行");
    }

    /// s31 判据三（同源）：广播的 `verdict` 词表必须**逐字等于**实现侧的唯一名册
    /// `domain::render::VERDICT_VALUES` —— 与 `commitModel` 引用 [`crate::domain::COMMIT_MODEL_VALUES`]
    /// 同一条理由：⛔ 不在 schema 侧手抄第二份清单。
    #[test]
    fn the_loudness_verdict_enum_is_the_producers_word_table() {
        let loudness = loudness_roster();
        let published: Vec<&str> = loudness["properties"]["verdict"]["enum"]
            .as_array()
            .expect("verdict 必须带 enum")
            .iter()
            .map(|value| value.as_str().expect("enum 的元素必须是字符串"))
            .collect();
        assert_eq!(
            published,
            crate::domain::render::VERDICT_VALUES.to_vec(),
            "广播的词表必须与实现侧 VERDICT_VALUES 同序同集"
        );
        // 非空断言：词表为空时上面那条等式会自我确认（两边都空）。
        assert!(!published.is_empty(), "verdict 词表不得为空");
    }

    /// 同上（`gainBound` 版）：广播的词表必须逐字等于实现侧的
    /// [`crate::domain::render::BOUND_VALUES`] 再加一个 `null`（没给目标时
    /// 没有施加级 ⇒ 该键是 `null`，词表必须如实收它）。
    #[test]
    fn the_loudness_gain_bound_enum_is_the_producers_word_table_plus_null() {
        let loudness = loudness_roster();
        let published: Vec<Value> = loudness["properties"]["gainBound"]["enum"]
            .as_array()
            .expect("gainBound 必须带 enum")
            .clone();
        let mut expected: Vec<Value> = crate::domain::render::BOUND_VALUES
            .iter()
            .map(|name| Value::from(*name))
            .collect();
        expected.push(Value::Null);
        assert_eq!(
            published, expected,
            "广播的词表必须与实现侧 BOUND_VALUES 同序同集，再加 null"
        );
        assert!(published.len() > 1, "gainBound 词表不得只有 null");
    }

    /// s31 判据四（把"为什么不做"钉成读数）：`unsupportedCounts` **保持弱声明**。
    ///
    /// 它是 `BTreeMap<&'static str, u64>` 的直译：键集是 `KNOWN_UNSUPPORTED_KEYS` 的**子集**、
    /// 而且**可以为空**（一次干净的渲染就是 `{}`）。校验器现读的六个关键字
    /// （`type` / `required` / `const` / `enum` / `properties` / `items`）里没有一个能表达
    /// "键名必须来自这张表"—— 那要 `propertyNames`（或 `additionalProperties`），
    /// 见台账 §22.22 路线甲。⛔ 把十枚键名铺成 `properties` 并集就是假广播：声明了十条
    /// "这些键会出现"，而真实响应一条都没有。与 s30 的
    /// `the_three_item_slots_delegate_to_their_rosters_while_ops_stays_weak` 同形。
    #[test]
    fn the_unsupported_counts_slot_stays_weak_on_purpose() {
        let schema = render_master();
        let counts = schema["properties"]["unsupportedCounts"].clone();
        assert_eq!(
            counts,
            json!({"type": "object"}),
            "unsupportedCounts 仍应是弱声明；要收紧它，先给校验器补 propertyNames（§22.22 路线甲）"
        );
        // 但它的**值域**是确定的（整数计数）⇒ 这一句留给人读，不留成假声明。
        let declared = counts.as_object().expect("unsupportedCounts 必须是对象");
        assert!(
            !declared.contains_key("additionalProperties"),
            "校验器不支持 additionalProperties ⇒ 广播里也不许出现这个关键字"
        );
        assert!(
            !declared.contains_key("propertyNames"),
            "同上：propertyNames 也不受支持，声明了就是假广播"
        );
    }

    /// s32 判据一：`data.automation` 从**完全没有条目**变成 14 键名册，且逐层都有形状。
    ///
    /// 与 s31 那批的差别写在 `automation_roster` 的文档里：别的槽是"裸对象填紧"，
    /// 这一处是**补一条从未广播的键**。⛔ 只断言"非空"是不够的 —— 本票要的是
    /// 每一层的键数与"声明的每个键都 required"（每次成功渲染都发这块，见 `details()` 的
    /// `map.insert("automation", …)` 那一句是**无条件**的）。
    #[test]
    fn the_automation_slot_is_declared_and_delegates_to_its_rosters() {
        let schema = render_master();
        let automation = schema["properties"]["automation"].clone();
        assert_ne!(
            automation,
            json!({"type": "object"}),
            "s32 之前 `automation` 压根不在 properties 里；填成裸对象也算没做"
        );
        assert!(
            schema["required"]
                .as_array()
                .expect("顶层必须有 required")
                .contains(&Value::from("automation")),
            "每次都发的键必须在 required 里"
        );

        let keys = automation["properties"]
            .as_object()
            .expect("automation 必须有 properties")
            .len();
        assert_eq!(keys, 14, "automation 的名册键数 = 生产者 to_value 的键数");
        assert_eq!(
            automation["required"]
                .as_array()
                .expect("automation 必须有 required")
                .len(),
            keys,
            "名册里声明的每个键都必须 required"
        );

        // 内层逐层：granularity 3 / domainTransfer 3 / tracks[] 3 / lanes[] 15。
        let inner = |slot: &str| {
            automation["properties"][slot]["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("{slot} 必须是对象名册"))
                .len()
        };
        assert_eq!(inner("granularity"), 3, "granularity 是 3 键");
        assert_eq!(inner("domainTransfer"), 3, "domainTransfer 是 3 键");
        let track_items = automation["properties"]["tracks"]["items"].clone();
        assert_eq!(
            track_items["properties"]
                .as_object()
                .expect("tracks 的元素必须是对象名册")
                .len(),
            3,
            "tracks[] 是 3 键（node / track / lanes）"
        );
        let lane_items = track_items["properties"]["lanes"]["items"].clone();
        assert_eq!(
            lane_items["properties"]
                .as_object()
                .expect("lanes 的元素必须是对象名册")
                .len(),
            15,
            "lanes[] 是 15 键"
        );

        // 三处 `const` 是"每次成功渲染都逐字相同"的东西：`wired` / 块长 / 两份目标清单。
        assert_eq!(
            automation["properties"]["wired"],
            json!({"type": "boolean", "const": true}),
            "automation 接了才敢声明 wired 恒真"
        );
        assert_eq!(
            automation["properties"]["granularity"]["properties"]["blockSize"]["const"],
            serde_json::json!(yeban_render::render::L1_BLOCK_SIZE),
            "blockSize 必须指到 L1_BLOCK_SIZE 本身，⛔ 第二份 128"
        );
    }

    /// s32 判据二：名册必须**接得住真实形状**、**接不住破损形状**，且八个 `null` 是常态。
    #[test]
    fn the_automation_roster_rejects_broken_values_and_accepts_the_null_shape() {
        let schema = render_master();
        let automation = schema["properties"]["automation"].clone();

        // ① 真实形状：一条解析到设备的 `DeviceParam` 泳道 + 一条**空泳道**（八个 null）。
        let resolved_lane = json!({
            "target": "DeviceParam",
            "points": 3,
            "readEnabled": true,
            "writeMode": "Touch",
            "staticValue": -3.0,
            "supported": true,
            "evaluable": true,
            "applied": true,
            "firstTick": 0,
            "lastTick": 1920,
            "firstValue": 0.5,
            "lastValue": 0.25,
            "resolvedDeviceId": "00000000000000000000000007",
            "resolvedParamName": "input_gain_db",
            "unresolved": null,
        });
        let empty_lane = json!({
            "target": "TrackVolume",
            "points": 0,
            "readEnabled": false,
            "writeMode": "Off",
            "staticValue": null,
            "supported": true,
            "evaluable": false,
            "applied": false,
            "firstTick": null,
            "lastTick": null,
            "firstValue": null,
            "lastValue": null,
            "resolvedDeviceId": null,
            "resolvedParamName": null,
            "unresolved": null,
        });
        let granularity = json!({
            "blockSize": 128,
            "curve": "每块起点取一次曲线值",
            "smoothing": "块内逐样本一阶低通",
        });
        let transfer =
            json!({"ratio": "db_to_linear(自动化 dB)", "adr": "R55", "denominator": "静态值"});
        let track = json!({"node": "00000000000000000000000001", "track": "Lead", "lanes": [resolved_lane, empty_lane]});
        let legal = json!({
            "wired": true,
            "evaluator": "YebanProjectV1::automation_value_at",
            // 两处 `const` ⇒ 夹具只能用生产者那两份名册本身，⛔ 在这里手抄一遍清单。
            "targetsSupported": serde_json::json!(crate::domain::render::TARGETS_SUPPORTED),
            "targetsUnsupported": serde_json::json!(crate::domain::render::TARGETS_UNSUPPORTED),
            "appliedDeviceParamNames":
                serde_json::json!(yeban_render::automation::APPLIED_DEVICE_PARAM_NAMES),
            "granularity": granularity,
            "domainTransfer": transfer,
            "smoother": "yeban_dsp::smoothing::ParamSmoother",
            "timeConstantSeconds": 0.005,
            "lanes": 2,
            "evaluableLanes": 1,
            "appliedLanes": 1,
            "unsupportedLanes": 0,
            "tracks": [track],
        });
        validate(&automation, &legal).expect("真实形状必须过名册（含八个 null 的常态）");

        // ② 每一层各缺一个 required 键 ⇒ 红在那一条路径上。
        let mut missing_top = legal.clone();
        missing_top["granularity"] = json!(null);
        assert_eq!(
            validate(&automation, &missing_top)
                .expect_err("granularity 换成 null 必须红")
                .path,
            "$.granularity"
        );
        let mut without_key = legal.clone();
        without_key
            .as_object_mut()
            .expect("legal 是对象")
            .remove("smoother");
        assert_eq!(
            validate(&automation, &without_key)
                .expect_err("名册里的每个键都 required")
                .path,
            "$.smoother"
        );
        let mut bad_granularity = legal.clone();
        bad_granularity["granularity"] = json!({"blockSize": 128, "curve": "x"});
        assert_eq!(
            validate(&automation, &bad_granularity)
                .expect_err("granularity 缺 smoothing 必须红（递归到第二层）")
                .path,
            "$.granularity.smoothing"
        );
        let mut bad_track = legal.clone();
        bad_track["tracks"][0]
            .as_object_mut()
            .expect("track")
            .remove("lanes");
        assert_eq!(
            validate(&automation, &bad_track)
                .expect_err("tracks[] 缺 lanes 必须红")
                .path,
            "$.tracks[0].lanes"
        );
        let mut bad_lane = legal.clone();
        bad_lane["tracks"][0]["lanes"][0]
            .as_object_mut()
            .expect("lane")
            .remove("unresolved");
        assert_eq!(
            validate(&automation, &bad_lane)
                .expect_err("lanes[] 缺 unresolved 必须红（⛔ 不静默省略键）")
                .path,
            "$.tracks[0].lanes[0].unresolved"
        );

        // ③ 词表与 const：编不出来的东西必须红。
        let mut ghost_target = legal.clone();
        ghost_target["tracks"][0]["lanes"][0]["target"] = json!("TrackMute");
        assert_eq!(
            validate(&automation, &ghost_target)
                .expect_err("不存在的目标变体必须红")
                .path,
            "$.tracks[0].lanes[0].target"
        );
        let mut ghost_mode = legal.clone();
        ghost_mode["tracks"][0]["lanes"][0]["writeMode"] = json!("Ride");
        assert_eq!(
            validate(&automation, &ghost_mode)
                .expect_err("DAW 借来的词不在写模式名册里")
                .path,
            "$.tracks[0].lanes[0].writeMode"
        );
        let mut flipped = legal.clone();
        flipped["wired"] = json!(false);
        assert!(
            validate(&automation, &flipped).is_err(),
            "wired 是 const true ⇒ 翻成 false 必须红"
        );
        let mut other_block = legal.clone();
        other_block["granularity"]["blockSize"] = json!(64);
        assert!(
            validate(&automation, &other_block).is_err(),
            "块长不是 L1_BLOCK_SIZE ⇒ 广播必须红"
        );
        let mut extra_supported = legal.clone();
        extra_supported["targetsSupported"] = json!([
            "TrackVolume",
            "TrackPan",
            "SendGain",
            "DeviceParam",
            "Macro"
        ]);
        assert!(
            validate(&automation, &extra_supported).is_err(),
            "把 Macro 说成消费是假话，const 必须拦住"
        );

        // ④ 类型：计数与 tick 是整数，给字符串/小数都要红。
        let mut string_points = legal.clone();
        string_points["tracks"][0]["lanes"][0]["points"] = json!("3");
        assert!(
            validate(&automation, &string_points).is_err(),
            "points 必须是整数"
        );
        let mut fraction_tick = legal.clone();
        fraction_tick["tracks"][0]["lanes"][0]["lastTick"] = json!(1920.5);
        assert!(
            validate(&automation, &fraction_tick).is_err(),
            "tick 必须是整数"
        );
    }

    /// s32 判据三（同源）：两张词表必须**逐字等于**实现侧的名册，
    /// `appliedDeviceParamNames` 的白名单必须**非空且含真实名字**（⛔ 空数组冒充"支持了"）。
    #[test]
    fn the_automation_word_tables_are_the_producers_rosters() {
        let schema = render_master();
        let automation = schema["properties"]["automation"].clone();
        let lane_props = automation["properties"]["tracks"]["items"]["properties"]["lanes"]["items"]
            ["properties"]
            .clone();
        assert_eq!(
            lane_props["target"]["enum"],
            serde_json::json!(crate::domain::render::TARGET_VALUES),
            "target 的枚举必须逐字等于 TARGET_VALUES（同序同集）"
        );
        assert_eq!(
            lane_props["writeMode"]["enum"],
            serde_json::json!(crate::domain::notes::LANE_WRITE_MODES),
            "writeMode 必须引用解析器在读的那份 LANE_WRITE_MODES，⛔ 第二份手抄"
        );

        let names = automation["properties"]["appliedDeviceParamNames"]["const"]
            .as_array()
            .expect("appliedDeviceParamNames 必须是数组")
            .clone();
        assert!(
            !names.is_empty(),
            "白名单为空 = 广播说'DeviceParam 有落点'而实际一条都没有"
        );
        assert!(
            names.contains(&Value::from("input_gain_db")),
            "渲染夹具真的用 input_gain_db 走通落点 ⇒ 白名单必须含它"
        );
    }

    /// s33 判据一（接线 + 单一来源）：三个提案类工具的 `data.merge` 广播的**就是**
    /// [`merge_shape_roster`]，而这份名册的 `properties` 与外层 [`merge_proposal`] 逐字同源
    /// —— 差的只有 `commitModel` 一键（派发器只把它注入**外层** `data`）。
    ///
    /// `9`／`9`／`8` 三个数是 `domain::apply_merge` 长形状的现读键数，写死在这里当
    /// **防掏空下界**：谁把名册删短，这条就红，⛔ 不会只剩"schema 里有 merge 这个键"这种空话。
    /// （⭐ T-FIX-563：`nextStep` 进名册前是 `7`／`7`／`8` —— 长形状 7 键、名册 7 键、
    /// 内层 `commit` 8 键。）
    #[test]
    fn the_three_merge_slots_share_one_roster_and_omit_commit_model() {
        for (label, schema) in [
            ("yeban_propose_section", propose_section()),
            ("yeban_edit_notes", edit_notes()),
            ("yeban_set_macro", set_macro()),
        ] {
            let slot = schema["properties"]["merge"].clone();
            assert_ne!(
                slot,
                json!({"type": "object"}),
                "`{label}` 的 merge 不得退回裸声明"
            );
            assert_eq!(
                slot,
                merge_shape_roster(),
                "`{label}` 广播的 merge 槽必须与名册函数逐字相同"
            );
            // `merge` 只在 `autoMerge: true` 分支出现（缺省形状里根本没有这个键）
            // ⇒ ⛔ 不许进顶层 `required`，否则缺省回执就违反自己的 schema。
            let required = schema["required"].as_array().expect("required 必须是数组");
            assert!(
                !required.iter().any(|name| name == "merge"),
                "`{label}` 的缺省形状没有 merge ⇒ 它不得进顶层 required"
            );
        }

        let slot = merge_shape_roster();
        assert_eq!(
            slot["required"]
                .as_array()
                .expect("required 必须是数组")
                .len(),
            9,
            "`data.merge` 的恒发键数（现读 `apply_merge` 的长形状字面量）"
        );
        assert_eq!(
            slot["properties"]
                .as_object()
                .expect("properties 必须是对象")
                .len(),
            9,
            "`data.merge` 的声明键数必须与 required 同数（这一槽只有一种形状 ⇒ 一个都不能少）"
        );
        assert_eq!(
            slot["properties"]["commit"]["required"]
                .as_array()
                .expect("commit.required 必须是数组")
                .len(),
            8,
            "内层 `commit` 的键数（现读同一处字面量）"
        );

        // 单一来源的另一半方向：外层与这一槽的 `properties` 只差 `commitModel` 一键。
        let mut outer = merge_proposal()["properties"]
            .as_object()
            .expect("外层 properties 必须是对象")
            .clone();
        assert!(
            outer.remove(crate::tools::COMMIT_MODEL_KEY).is_some(),
            "外层 `yeban_merge_proposal` 必须带 commitModel（它是派发器注入外层 data 的键）"
        );
        assert_eq!(
            Value::Object(outer),
            slot["properties"],
            "外层去掉 commitModel 后必须与 `data.merge` 的 properties 逐字相同 —— \
             两处都是 `apply_merge` 的输出，各自手抄就会漂移"
        );
        assert!(
            slot["properties"]
                .get(crate::tools::COMMIT_MODEL_KEY)
                .is_none(),
            "`data.merge` 里⛔ 没有 commitModel：派发器只注入外层，这一槽是未注入的原始 data"
        );
    }

    /// s33 判据共用的破损核对：把 `broken` 喂进 [`merge_shape_roster`]，必须红在 `path` 上。
    ///
    /// 做成小函数而不是闭包，是为了让每条 `label` 都带上"红在点名路径"这句同一口径的断言。
    #[track_caller]
    fn merge_slot_rejects(label: &str, broken: &Value, path: &str) {
        let violation = validate(&merge_shape_roster(), broken)
            .err()
            .unwrap_or_else(|| panic!("`{label}` 必须被拒，但校验通过了: {broken}"));
        assert_eq!(violation.path, path, "`{label}` 必须红在点名的路径上");
    }

    /// s33 判据二（牙齿）：`data.merge` 名册**真的会拒** —— 少键／错型／嵌套错型都要红在
    /// 点名它的路径上；同时钉住"这一槽**只有长形状**"那句现读的话：把 `apply_merge` 的
    /// **幂等短形状**喂进这一槽必须红（短形状只可能出现在外层，见名册文档里的可达性推理）。
    ///
    /// 合法夹具的键集**逐字**取自 `domain::apply_merge` 长形状那段 `json!`。
    #[test]
    fn the_merge_slot_rejects_the_idempotent_shape_and_broken_values() {
        let proposal = json!({
            "proposalId": "01PROPOSAL",
            "branch": "proposal/01PROPOSAL",
            "kind": "section",
            "title": "t",
            "description": "d",
            "status": "merged",
            "baseCommit": "01BASE",
            "headCommit": "01HEAD",
            "mergeCommit": "01MERGE",
            "createdAt": 1_760_000_000_000_i64,
            "resolvedAt": 1_760_000_000_500_i64,
            "resolution": "merge proposal 01PROPOSAL",
            "opCount": 1,
            "opKinds": ["SetTempo"],
            "ops": []
        });
        let fresh = json!({
            "merged": true,
            "alreadyMerged": false,
            "appliedOps": 1,
            "baseCommitMoved": false,
            "persisted": false,
            "nextStep": {
                "action": "合并只改活跃工程内存态；调用 yeban_save_project 落盘后再结束会话",
                "tool": "yeban_save_project",
                "arguments": {}
            },
            "projectDigest": "sha256:abc",
            "commit": {
                "id": "01COMMIT",
                "branch": "main",
                "message": "merge proposal 01PROPOSAL",
                "atomicBatch": true,
                "parents": ["01BASE", "01HEAD"],
                "parentCount": 2,
                "isMerge": true,
                "depth": 12
            },
            "proposal": proposal,
        });
        let slot = merge_shape_roster();

        // ① 合法长形状必须先过（否则后面的红可能只是"整份都不合法"）。
        validate(&slot, &fresh)
            .unwrap_or_else(|violation| panic!("合法 `data.merge` 必须通过: {violation}"));
        // `projectDigest` 声明成可空是真话：生产者是
        // `active_project().map_or(Value::Null, …)`（⛔ 不是这里的宽松）。
        let mut nullable_digest = fresh.clone();
        nullable_digest["projectDigest"] = Value::Null;
        validate(&slot, &nullable_digest)
            .unwrap_or_else(|violation| panic!("projectDigest 给 null 必须放行: {violation}"));

        // 落盘后 `nextStep` 为 null；`persisted:true` 时这条也必须过。
        let mut persisted_true = fresh.clone();
        persisted_true["persisted"] = Value::Bool(true);
        persisted_true["nextStep"] = Value::Null;
        validate(&slot, &persisted_true).unwrap_or_else(|violation| {
            panic!("persisted:true + nextStep:null 必须放行: {violation}")
        });

        // 红对照：旧回执没有 `persisted` ⇒ 必须红在点名它的路径上。
        let mut no_persisted = fresh.clone();
        no_persisted
            .as_object_mut()
            .expect("对象")
            .remove("persisted");
        merge_slot_rejects("旧回执缺 persisted", &no_persisted, "$.persisted");

        // ② 幂等**短形状**在这一槽里必须红（它是外层的另一种形状，不是这一槽的）。
        let short = json!({
            "merged": true,
            "alreadyMerged": true,
            "appliedOps": 0,
            "proposal": proposal
        });
        merge_slot_rejects("幂等短形状", &short, "$.baseCommitMoved");

        // ③ 逐条破损值：红在**点名它的路径**上（只报"整体红"不算点名）。
        let mut no_merged = fresh.clone();
        no_merged.as_object_mut().expect("对象").remove("merged");
        merge_slot_rejects("少一个 required 键", &no_merged, "$.merged");

        let mut digest_is_int = fresh.clone();
        digest_is_int["projectDigest"] = json!(5);
        merge_slot_rejects("projectDigest 给整数", &digest_is_int, "$.projectDigest");

        let mut applied_ops_is_string = fresh.clone();
        applied_ops_is_string["appliedOps"] = json!(1.to_string());
        merge_slot_rejects(
            "appliedOps 给字符串",
            &applied_ops_is_string,
            "$.appliedOps",
        );

        let mut base_commit_moved_is_string = fresh.clone();
        base_commit_moved_is_string["baseCommitMoved"] = json!("yes");
        merge_slot_rejects(
            "baseCommitMoved 给字符串",
            &base_commit_moved_is_string,
            "$.baseCommitMoved",
        );

        let mut commit_without_depth = fresh.clone();
        commit_without_depth.as_object_mut().expect("对象")["commit"]
            .as_object_mut()
            .expect("对象")
            .remove("depth");
        merge_slot_rejects(
            "内层 commit 少 depth",
            &commit_without_depth,
            "$.commit.depth",
        );

        let mut parents_are_ints = fresh.clone();
        parents_are_ints["commit"]["parents"] = json!([1]);
        merge_slot_rejects(
            "commit.parents 的元素给整数",
            &parents_are_ints,
            "$.commit.parents[0]",
        );

        let mut proposal_without_op_count = fresh.clone();
        proposal_without_op_count["proposal"]
            .as_object_mut()
            .expect("对象")
            .remove("opCount");
        merge_slot_rejects(
            "proposal 少 opCount",
            &proposal_without_op_count,
            "$.proposal.opCount",
        );
    }

    /// s34 判据一（接线 + 防掏空）：三个提案类工具广播的 `data.willCreate` 必须**逐字等于**
    /// 同一份 `will_create_roster()`，顶层九键与六条清单的元素键数**逐个点名**。
    ///
    /// 本票真正的增量在 `yeban_set_macro`：它在 s34 之前只声明了 `opCount`/`opKinds` **两键**
    /// （六条清单连键名都没有），而生产者同样发出那六条**空数组** ⇒ 那里的旧声明是"少说"的谎约。
    #[test]
    fn the_three_will_create_slots_share_one_roster_and_pin_all_eight_keys() {
        for (label, schema) in [
            ("yeban_propose_section", propose_section()),
            ("yeban_edit_notes", edit_notes()),
            ("yeban_set_macro", set_macro()),
        ] {
            let slot = schema["properties"]["willCreate"].clone();
            assert_ne!(
                slot,
                json!({"type": "object"}),
                "`{label}` 的 willCreate 不得退回裸声明"
            );
            assert_eq!(
                slot,
                will_create_roster(),
                "`{label}` 广播的 willCreate 必须与名册函数逐字相同"
            );
        }

        let roster = will_create_roster();
        // 顶层九键（现读 `summarize_ops` 末尾那份 `json!({...})` 字面量）。
        assert_eq!(
            roster["required"]
                .as_array()
                .expect("required 必须是数组")
                .len(),
            9,
            "`willCreate` 的恒发键数"
        );
        assert_eq!(
            roster["properties"]
                .as_object()
                .expect("properties 必须是对象")
                .len(),
            9,
            "`willCreate` 的声明键数必须与 required 同数（这一槽只有一种形状）"
        );

        // 六条清单逐条数**元素**键数：4/3/3/5/5 ＋ routingNodes 的元素是字符串。
        for (slot, keys) in [
            ("sections", 4),
            ("tracks", 3),
            ("clipPoolEntries", 3),
            ("placements", 5),
            ("routingEdges", 5),
        ] {
            let items = roster["properties"][slot]["items"].clone();
            assert_eq!(
                items["required"].as_array().expect("required").len(),
                keys,
                "`willCreate.{slot}[]` 的元素键数（防掏空下界）"
            );
            assert_eq!(
                items["properties"].as_object().expect("properties").len(),
                keys,
                "`willCreate.{slot}[]` 的元素声明键数必须与 required 同数"
            );
        }
        assert_eq!(
            roster["properties"]["routingNodes"]["items"],
            json!({"type": "string"}),
            "routingNodes 的元素是 `EntityId` 规范串（生产者 `Vec<Value::from(node.to_canonical_string())`）"
        );

        // 词表的两样处理：tracks[].kind 上 `enum` 且**引用**唯一名册；routingEdges[].kind 故意不上。
        let declared: Vec<&str> =
            roster["properties"]["tracks"]["items"]["properties"]["kind"]["enum"]
                .as_array()
                .expect("kind 的 enum 必须是数组")
                .iter()
                .map(|item| item.as_str().expect("enum 的元素必须是字符串"))
                .collect();
        assert_eq!(
            declared,
            crate::domain::notes::TRACK_KINDS.to_vec(),
            "`tracks[].kind` 的 enum 必须是 `TRACK_KINDS` 那一份名册本身（⛔ 手抄第二份）"
        );
        assert!(
            roster["properties"]["routingEdges"]["items"]["properties"]["kind"]["enum"].is_null(),
            "`routingEdges[].kind` 的封闭词表登记在 `schemas/project.schema.json` ⇒ 这里⛔ 抄第三份"
        );
    }

    /// s34 判据二（防漂移，真生产者）：拿 `section_build::plan` 的**真实 op 批次**过一遍
    /// `summarize_ops`，把产出的 `willCreate` 喂进三个广播槽，并逐层做**键集等式**。
    ///
    /// 为什么必须有这一条：`willCreate` 的键集合是生产者字面量的读数，⛔ 靠手抄数字守不住
    /// （判据一里的 8/4/3/3/5/5 只防"删短名册"，不防"生产者加了一个键"）。
    /// 夹具参数逐字取自常驻判据 `unwired_is_derived_from_the_real_ops` 那一枚 ——
    /// 它已实测这个批次同时含 `AddClip`/`AddTrack`/`AddClipPlacement`/`AddRoutingNode`/`ConnectRouting`，
    /// 于是六条清单**都非空**（本条先对此断言，否则下面的读数全是空集自证）。
    #[test]
    fn the_will_create_roster_matches_what_the_producer_emits() {
        let project = yeban_model::samples::filled_project();
        let plan = crate::domain::section_build::plan(&project, "Chorus", "synthwave", 8, None)
            .expect("规划");
        let summary = crate::domain::section_build::summarize_ops(&plan.ops);

        // ① 六条清单必须各有内容（单位：条数），先点名哪一条空了。
        for slot in [
            "sections",
            "tracks",
            "clipPoolEntries",
            "placements",
            "routingNodes",
            "routingEdges",
        ] {
            let list = summary[slot]
                .as_array()
                .unwrap_or_else(|| panic!("`{slot}` 必须是数组"));
            assert!(
                !list.is_empty(),
                "夹具的 `{slot}` 清单为空 ⇒ 本条退化成空集自证"
            );
        }

        // ② 顶层键集等式：产出的八键 == 声明的 required 八键。
        // 先落成 `let` 绑定（s30 那枚 E0716 的教训：借临时值的数组会撞语句末释放）。
        let roster = will_create_roster();
        assert_eq!(
            assert_same_key_set(&summary, "willCreate", &roster),
            9,
            "生产者实际发出的键数"
        );

        // ③ 三个广播槽都必须放行同一份真产出。
        for (label, schema) in [
            ("yeban_propose_section", propose_section()),
            ("yeban_edit_notes", edit_notes()),
            ("yeban_set_macro", set_macro()),
        ] {
            validate(&schema["properties"]["willCreate"], &summary)
                .unwrap_or_else(|violation| panic!("`{label}` 必须放行真产出: {violation}"));
        }

        // ④ 元素层键集等式（逐条清单的第一个元素 vs 各自 items）。
        for (slot, keys) in [
            ("sections", 4),
            ("tracks", 3),
            ("clipPoolEntries", 3),
            ("placements", 5),
            ("routingEdges", 5),
        ] {
            let element = summary[slot].as_array().expect("数组")[0].clone();
            let items = roster["properties"][slot]["items"].clone();
            let name = format!("willCreate.{slot}[0]");
            assert_eq!(
                assert_same_key_set(&element, &name, &items),
                keys,
                "`{name}` 的实际键数"
            );
        }
    }

    /// s34 判据三（牙齿）：名册**真的会拒** —— 少键／错型／越词表／退回 s34 之前的形态，
    /// 每条都要红并**点名路径**；而宏调用那种"六条清单全空但八键在场"与 `gainDb: null` 必须放行。
    #[test]
    fn the_will_create_roster_rejects_broken_elements_and_accepts_the_empty_lists() {
        let roster = will_create_roster();
        let legal = json!({
            "opCount": 6,
            "noteCount": 4,
            "opKinds": ["SetSection", "AddTrack", "AddClip", "AddClipPlacement",
                        "AddRoutingNode", "ConnectRouting"],
            "sections": [{"id": "01S", "name": "Chorus", "startTick": 0, "endTick": 30720}],
            "tracks": [{"id": "01T", "name": "Lead", "kind": "Midi"}],
            "clipPoolEntries": [{"id": "01C", "name": "motif", "notes": 4}],
            "placements": [{"id": "01P", "trackId": "01T", "clipId": "01C",
                            "startTick": 0, "durationTicks": 30720}],
            "routingNodes": ["01N"],
            "routingEdges": [{"id": "01E", "sourceNode": "01T", "destinationNode": "01B",
                              "kind": "TrackToBus", "gainDb": null}],
        });
        validate(&roster, &legal)
            .unwrap_or_else(|violation| panic!("合法 `willCreate` 必须通过: {violation}"));

        // ① 宏调用形状：六条清单**全空**、九键在场 ⇒ 必须放行（这是"键恒发"这句真话的正面）。
        let mut macro_shape = legal.clone();
        for slot in [
            "sections",
            "tracks",
            "clipPoolEntries",
            "placements",
            "routingNodes",
            "routingEdges",
        ] {
            macro_shape[slot] = json!([]);
        }
        macro_shape["opCount"] = json!(2);
        macro_shape["opKinds"] = json!(["SetAutomationPoint", "SetAutomationPoint"]);
        validate(&roster, &macro_shape).expect("宏调用的清单是空数组，但键必须在场");

        // ② `gainDb` 给数也要放行（可空不等于必须空）。
        let mut numeric = legal.clone();
        numeric["routingEdges"].as_array_mut().expect("数组")[0]["gainDb"] = json!(-12.0);
        validate(&roster, &numeric).expect("显式增益边是 -12 dB，不是 null");

        // ③ 退回 s34 之前的形态：六条清单缺席 ⇒ 红在**第一个缺席键**上。
        let mut bare = legal.clone();
        for slot in [
            "sections",
            "tracks",
            "clipPoolEntries",
            "placements",
            "routingNodes",
            "routingEdges",
        ] {
            bare.as_object_mut().expect("对象").remove(slot);
        }
        assert_eq!(
            validate(&roster, &bare)
                .expect_err("清单缺席就是少发恒发键，必须红")
                .path,
            "$.sections"
        );

        // ④ 少一个元素键 ⇒ 点名到那一层那一个下标。
        let mut missing = legal.clone();
        missing["placements"].as_array_mut().expect("数组")[0]
            .as_object_mut()
            .expect("对象")
            .remove("durationTicks");
        assert_eq!(
            validate(&roster, &missing)
                .expect_err("placements 少 durationTicks 必须红")
                .path,
            "$.placements[0].durationTicks"
        );

        // ⑤ 错型：tick 给字符串。
        let mut wrong_type = legal.clone();
        wrong_type["sections"].as_array_mut().expect("数组")[0]["startTick"] = json!("0");
        assert_eq!(
            validate(&roster, &wrong_type)
                .expect_err("startTick 必须是整数")
                .path,
            "$.sections[0].startTick"
        );

        // ⑥ 越词表：`kind` 给模型没有的拼写（`TRACK_KINDS` 是四元封闭集）。
        let mut off_vocab = legal.clone();
        off_vocab["tracks"].as_array_mut().expect("数组")[0]["kind"] = json!("Drum");
        assert_eq!(
            validate(&roster, &off_vocab)
                .expect_err("Drum 不是 TrackKind 的变体名")
                .path,
            "$.tracks[0].kind"
        );

        // ⑦ 元素类型：routingNodes 的元素是字符串，给对象必须红在元素本身。
        let mut nodes_are_objects = legal.clone();
        nodes_are_objects["routingNodes"] = json!([{"id": "01N"}]);
        assert_eq!(
            validate(&roster, &nodes_are_objects)
                .expect_err("routingNodes 的元素必须是字符串")
                .path,
            "$.routingNodes[0]"
        );
    }

    /// s35 判据一：`data.target` 的五个变体名**必须逐字等于**生产者词表，
    /// 且每个变体的内层 `required` 与 `properties` **同源**（键数相等 = 不会"声明了却漏进 required"）。
    #[test]
    fn the_target_variant_names_are_the_producers_word_table() {
        let variants = automation_target_variants();
        let object = variants
            .as_object()
            .expect("变体名册必须是对象（`json!` 的字面量形状）");

        // ① 同集：与 `domain::render::TARGET_VALUES` 逐字一致（⛔ 第三份手抄）。
        // 这里⛔ 不比顺序：`serde_json::Map` 在本仓没开 `preserve_order`（现读根 `Cargo.toml`
        // 的 `serde_json = { version = "1.0.151" }` 无 features）⇒ 它是 `BTreeMap`，
        // 键**恒按字母序**读出。顺序由②里的 `required`（按 `entries` 装入序生成）承载。
        let mut declared: Vec<&str> = object.keys().map(String::as_str).collect();
        let mut producers: Vec<&str> = crate::domain::render::TARGET_VALUES.to_vec();
        declared.sort_unstable();
        producers.sort_unstable();
        assert_eq!(
            declared, producers,
            "`target` 的变体名必须与生产者词表同集（键序是字母序，见上）"
        );
        assert_eq!(
            object.len(),
            crate::domain::render::TARGET_VALUES.len(),
            "五个变体一个不少、一个不多"
        );

        // ② 逐变体的内层名册（生产者 = `AutomationTarget` 的字段名，snake_case 逐字）。
        let expected: [(&str, &[&str]); 5] = [
            ("TrackVolume", &["track_id"]),
            ("TrackPan", &["track_id"]),
            ("SendGain", &["track_id", "edge_id"]),
            ("DeviceParam", &["track_id", "slot_index", "param_index"]),
            ("Macro", &["track_id", "macro_index"]),
        ];
        for (name, keys) in expected {
            let variant = &object[name];
            let required: Vec<String> = variant["required"]
                .as_array()
                .expect("`required` 是数组")
                .iter()
                .map(|item| item.as_str().unwrap_or_default().to_owned())
                .collect();
            let mut inner: Vec<&str> = variant["properties"]
                .as_object()
                .expect("内层 `properties` 是对象")
                .keys()
                .map(String::as_str)
                .collect();
            let want: Vec<String> = keys.iter().copied().map(String::from).collect();
            assert_eq!(
                required, want,
                "`{name}` 的 required 必须逐字等于字段名册（含模型里的字段序）"
            );
            // `properties` 是 `BTreeMap` ⇒ 只能比**集合**；与 `required` 同集就是"同源"的读数
            // （`roster_typed` 由同一份 `entries` 同时生成两处，见其文档）。
            inner.sort_unstable();
            let mut want_sorted = want.iter().map(String::as_str).collect::<Vec<&str>>();
            want_sorted.sort_unstable();
            assert_eq!(
                inner, want_sorted,
                "`{name}` 的 properties 与 required 必须同集（声明了却漏进 required 会被这条抓到）"
            );
        }

        // ③ 三个 `*_index` 是 `usize` ⇒ 整数；两个 id 是 `EntityId` 的手写 `Serialize` ⇒ 字符串。
        for (variant, key, kind) in [
            ("DeviceParam", "slot_index", "integer"),
            ("DeviceParam", "param_index", "integer"),
            ("Macro", "macro_index", "integer"),
            ("SendGain", "edge_id", "string"),
            ("TrackVolume", "track_id", "string"),
        ] {
            assert_eq!(
                object[variant]["properties"][key]["type"],
                Value::from(kind),
                "`{variant}.{key}` 的类型读数必须来自 Rust 字段类型"
            );
        }
    }

    /// s35 判据二：`edit_automation` 的五处槽**真的委托**给名册（防掏空下界），
    /// 且没有一处留回"裸 `{"type": …}`"。
    #[test]
    fn the_five_edit_automation_slots_delegate_to_their_rosters() {
        let schema = edit_automation();
        let props = schema["properties"]
            .as_object()
            .expect("顶层 properties 是对象");

        let written_required = props["written"]["required"].as_array().expect("…");
        assert_eq!(
            written_required.len(),
            7,
            "`written` 的七键是生产者 `json!` 的读数"
        );
        assert_eq!(
            props["written"]["type"],
            json!(["object", "null"]),
            "`written` 可空（`self.write` 是 `Option`）"
        );
        // `read.values[]` 与 `valuesAfter[]` 共用一份六键名册（同一 `AutomationReading::to_value`）。
        let before = &props["read"]["properties"]["values"]["items"];
        let after = &props["valuesAfter"]["items"];
        assert_eq!(
            before, after,
            "两处必须同源：同一份 `AutomationReading::to_value`"
        );
        assert_eq!(
            before["required"].as_array().expect("…").len(),
            6,
            "`AutomationReading::to_value` 发六个键"
        );
        assert_eq!(
            props["lane"]["properties"]["domain"]["required"]
                .as_array()
                .expect("…")
                .len(),
            2,
            "`lane.domain` = `min`/`max`"
        );
        assert_eq!(
            props["target"]["properties"].as_object().expect("…").len(),
            crate::domain::render::TARGET_VALUES.len(),
            "五个变体一个不少、一个不多"
        );

        // ⛔ 五处都不许是"裸类型声明"（本轮的交付本身就是这条）。
        for name in ["target", "written"] {
            assert!(
                props[name].get("properties").is_some(),
                "`{name}` 必须是逐键名册，⛔ 裸 `type`"
            );
        }
        // 两处 array 槽各自都必须带**元素**名册（`valuesAfter` 与 `read.values` 同一份名册）。
        for (label, slot) in [
            ("valuesAfter", &props["valuesAfter"]),
            ("read.values", &props["read"]["properties"]["values"]),
        ] {
            assert!(
                slot.get("items").is_some(),
                "`{label}` 必须是逐键元素名册，⛔ 裸 `type`"
            );
        }
    }

    /// s35 判据三：破损值必红在**点名的路径**上、可空形状必放行；并如实钉住一条"留弱"读数。
    #[test]
    fn the_edit_automation_rosters_reject_broken_values_and_accept_the_nullable_ones() {
        let rejects = |label: &str, schema: &Value, broken: &Value, path: &str| {
            let violation = validate(schema, broken)
                .err()
                .unwrap_or_else(|| panic!("`{label}` 必须被拒，但校验通过了: {broken}"));
            assert_eq!(violation.path, path, "`{label}` 必须红在点名的路径上");
        };

        // ① `written`：七键齐 ⇒ 过；少 `op` ⇒ 红在 `$.op`；`curve` 名字不在词表 ⇒ 红在 `$.curve`。
        let written = json!({
            "pointId": "00000000000000000000000012",
            "tick": 1920,
            "value": 0.25,
            "curve": "Linear",
            "existed": false,
            "oldValue": null,
            "op": "setPoint",
        });
        assert!(
            validate(&automation_written(), &written).is_ok(),
            "`oldValue: null` 是常态（此前没有该 tick 的点），必须放行"
        );
        let mut written_without_op = written.clone();
        written_without_op
            .as_object_mut()
            .expect("对象")
            .remove("op");
        rejects(
            "written 少 op",
            &automation_written(),
            &written_without_op,
            "$.op",
        );
        rejects(
            "written 的 curve 错名",
            &automation_written(),
            &json!({
                "pointId": "00000000000000000000000012",
                "tick": 1920,
                "value": 0.25,
                "curve": "Linear-ish",
                "existed": false,
                "oldValue": -3.0,
                "op": "setPoint",
            }),
            "$.curve",
        );

        // ② `AutomationReading` 六键：`automationValue: null` 放行；`tick` 写成字符串 ⇒ 红在 `$.tick`。
        let reading = json!({
            "tick": 0,
            "automationValue": null,
            "staticValue": 0.5,
            "effectiveValue": 0.5,
            "source": "static",
            "readEnabled": false,
        });
        assert!(
            validate(&automation_reading_items(), &reading).is_ok(),
            "`automationValue: null` 与 `0.0` 可区分，是这条契约的意义所在"
        );
        rejects(
            "reading 的 tick 是字符串",
            &automation_reading_items(),
            &json!({
                "tick": "0",
                "automationValue": 0.0,
                "staticValue": 0.5,
                "effectiveValue": 0.5,
                "source": "static",
                "readEnabled": false,
            }),
            "$.tick",
        );

        // ③ `lane.domain`：整槽 `null` 放行；只有 `min` ⇒ 红在 `$.max`。
        // 可空性必须**嵌在一格里**测：[`validate`] 的入口恒要求顶层是对象
        // （它的口径是"校验 `result.data`"，见模块头），直接喂 `Value::Null` 测到的是那条入口约束，
        // ⛔ 不是这份名册的可空声明。
        let host = json!({
            "type": "object",
            "required": ["domain"],
            "properties": {"domain": automation_lane_domain()}
        });
        assert!(
            validate(&host, &json!({"domain": null})).is_ok(),
            "`lane.domain` 可空是常态（这条 lane 没声明定义域）"
        );
        assert!(
            validate(&host, &json!({"domain": {"min": -80.0, "max": 120.0}})).is_ok(),
            "非空时两键齐 ⇒ 放行"
        );
        rejects(
            "lane.domain 少 max",
            &automation_lane_domain(),
            &json!({"min": -80.0}),
            "$.max",
        );

        // ④ `target`：外部标签载荷逐个变体都要齐内键。
        let target = {
            let schema = edit_automation();
            schema["properties"]["target"].clone()
        };
        assert!(
            validate(
                &target,
                &json!({"DeviceParam": {"track_id": "00000000000000000000000007",
                                        "slot_index": 2, "param_index": 0}})
            )
            .is_ok(),
            "`DeviceParam` 的三个内键齐 ⇒ 放行"
        );
        rejects(
            "target 的 SendGain 少 edge_id",
            &target,
            &json!({"SendGain": {"track_id": "00000000000000000000000007"}}),
            "$.SendGain.edge_id",
        );
        // **如实钉住"留弱"这条读数**（与 `the_unsupported_counts_slot_stays_weak_on_purpose` 同一口径）：
        // 校验器没有 `min/maxProperties` 与 `propertyNames`（§22.22 路线甲）⇒ "恰好一键"与
        // "不许出现第六个变体名"在这一槽上**不可机械断言**，空对象在这一槽上过得了。
        assert!(
            validate(&target, &json!({})).is_ok(),
            "这是**已知**的弱面，写成读数而不是写成假象：等路线甲落地才收紧"
        );
    }

    /// 把"生产者的键集"与"schema 的 `required` 键集"当**两个读数**比对（同集才算声明到位）。
    ///
    /// 比的是集合不是顺序：`serde_json::Map` 在本仓没开 `preserve_order` ⇒ 键恒按字母序读出，
    /// 顺序没有任何契约含义（`required` 数组里的顺序只是我声明的字段序，供人读）。
    #[track_caller]
    fn assert_same_key_set(produced: &Value, roster_name: &str, schema: &Value) -> usize {
        let keys = produced
            .as_object()
            .unwrap_or_else(|| panic!("`{roster_name}` 的产出必须是对象"))
            .keys()
            .map(String::as_str)
            .collect::<Vec<&str>>();
        let mut declared = schema["required"]
            .as_array()
            .unwrap_or_else(|| panic!("`{roster_name}` 的 `required` 必须是数组"))
            .iter()
            .map(|item| item.as_str().expect("required 元素是字符串"))
            .collect::<Vec<&str>>();
        let mut produced_sorted = keys.clone();
        produced_sorted.sort_unstable();
        declared.sort_unstable();
        assert_eq!(
            produced_sorted, declared,
            "`{roster_name}`：产出的键集与声明的键集必须同集（少声明 ⇒ agent 只能试；多声明 ⇒ 谎约）"
        );
        keys.len()
    }

    /// s35 判据四（牙齿）：`yeban_query_engine_state` 的 `data.track` **整条**名册
    /// 由**真生产者**验一遍 —— 取 `filled_project()` 里第一条带设备的音轨，调
    /// `domain::engine_state::snapshot` 拿真实 `data.track`，逐层比对键集并整体校验。
    ///
    /// 这一条为什么长这样：`track` 是本轮唯一"生产者与声明分在两处拼装"的槽
    /// （`device_chain_value` 的七键 + `snapshot` 追加的 `sends` ⇒ 八键），
    /// ⛔ 靠手抄数字守不住；把真响应喂进名册才叫读数。
    #[test]
    fn the_query_track_roster_accepts_the_measured_snapshot_and_shares_its_key_sets() {
        use crate::domain::engine_state::{HostReadings, ReadingsCursor, SessionInputs, snapshot};
        let project = yeban_model::samples::filled_project();
        let session = yeban_model::SessionRuntimeState::new();
        let track_id = *project
            .tracks
            .iter()
            .find(|(_, track)| !track.devices.is_empty())
            .expect("样本工程里必须有带设备的音轨")
            .0;
        let undo = crate::undo_session::UndoState::new("yeban-app")
            .display(&yeban_model::CommitGraph::new());
        let data = snapshot(
            &project,
            SessionInputs {
                session: &session,
                undo: &undo,
                undo_cursor: 0,
                history: &yeban_model::HistoryStats::default(),
            },
            HostReadings {
                mirror: None,
                scene_launches_applied: None,
                pdc: None,
            },
            Some(track_id),
            ReadingsCursor {
                revision: 0,
                tail: &[],
                since: None,
            },
        )
        .expect("快照");
        let schema = query_engine_state();
        let props = schema["properties"].as_object().expect("顶层 properties");
        let track = &data["track"];

        // ① 逐层键集：track 八键 / devices[] 十二键 / params[] 七键 / inserts[] 九键 / sends[] 八键。
        assert_eq!(assert_same_key_set(track, "track", &props["track"]), 8);
        let devices = track["devices"].as_array().expect("devices 是数组");
        assert!(
            !devices.is_empty(),
            "夹具必须给出非空设备链，否则下面的读数全是空集自证"
        );
        for device in devices {
            assert_eq!(
                assert_same_key_set(
                    device,
                    "devices[]",
                    &props["track"]["properties"]["devices"]["items"]
                ),
                12
            );
            for param in device["params"].as_array().expect("params 是数组") {
                assert_same_key_set(
                    param,
                    "devices[].params[]",
                    &props["track"]["properties"]["devices"]["items"]["properties"]["params"]["items"],
                );
            }
        }
        for insert in track["inserts"].as_array().expect("inserts 是数组") {
            assert_eq!(
                assert_same_key_set(
                    insert,
                    "inserts[]",
                    &props["track"]["properties"]["inserts"]["items"]
                ),
                9
            );
        }
        for send in track["sends"].as_array().expect("sends 是数组") {
            assert_same_key_set(
                send,
                "track.sends[]",
                &props["track"]["properties"]["sends"]["items"],
            );
        }

        // ② 真响应必须**整条**过名册（键集对上但类型不对，也会在这里红）。
        validate(&props["track"], track)
            .unwrap_or_else(|violation| panic!("真实 `data.track` 必须通过名册: {violation}"));

        // ③ 键数⛔ 不许被掏空：声明的 `required` 与逐层键数就钉在这几个数字上。
        assert_eq!(props["track"]["required"].as_array().expect("…").len(), 8);
        assert_eq!(
            props["track"]["properties"]["devices"]["items"]["required"]
                .as_array()
                .expect("…")
                .len(),
            12
        );
        assert_eq!(
            props["track"]["properties"]["devices"]["items"]["properties"]["params"]["items"]
                ["required"]
                .as_array()
                .expect("…")
                .len(),
            7
        );
        assert_eq!(
            props["track"]["properties"]["inserts"]["items"]["required"]
                .as_array()
                .expect("…")
                .len(),
            9
        );
        // ④ 两处 `kind` 的词表⛔ 不是手抄：与输入侧同一份 `TRACK_KINDS` / `DEVICE_KINDS` 同集。
        for (slot, table) in [
            (
                &props["track"]["properties"]["kind"],
                crate::domain::notes::TRACK_KINDS.to_vec(),
            ),
            (
                &props["track"]["properties"]["devices"]["items"]["properties"]["kind"],
                crate::domain::notes::DEVICE_KINDS.to_vec(),
            ),
            (
                &props["track"]["properties"]["inserts"]["items"]["properties"]["deviceKind"],
                crate::domain::notes::DEVICE_KINDS.to_vec(),
            ),
        ] {
            assert_eq!(
                slot["enum"],
                Value::Array(table.into_iter().map(Value::from).collect()),
                "`kind` 的词表必须逐字等于生产者侧的那一份名册"
            );
        }
    }

    /// s35 判据五：`stateSources` 的十六键**实测**等于生产者那段 `json!` 的键集，且十六个值全为字符串。
    #[test]
    fn the_state_sources_roster_is_the_producers_sixteen_string_keys() {
        use crate::domain::engine_state::{HostReadings, ReadingsCursor, SessionInputs, snapshot};
        let project = yeban_model::samples::filled_project();
        let session = yeban_model::SessionRuntimeState::new();
        let undo = crate::undo_session::UndoState::new("yeban-app")
            .display(&yeban_model::CommitGraph::new());
        let data = snapshot(
            &project,
            SessionInputs {
                session: &session,
                undo: &undo,
                undo_cursor: 0,
                history: &yeban_model::HistoryStats::default(),
            },
            HostReadings {
                mirror: None,
                scene_launches_applied: None,
                pdc: None,
            },
            None,
            ReadingsCursor {
                revision: 0,
                tail: &[],
                since: None,
            },
        )
        .expect("快照");
        let schema = state_sources();
        assert_eq!(
            assert_same_key_set(&data["stateSources"], "stateSources", &schema),
            16,
            "生产者发十六个来源键（`playhead` … `historyPrunedTotal`）"
        );
        validate(&schema, &data["stateSources"])
            .unwrap_or_else(|violation| panic!("真实 `stateSources` 必须通过: {violation}"));
        // 十六个值全是字符串（没有一个数字/对象/可空）—— 这条决定了名册里⛔ 不出现 `null`。
        for (key, value) in data["stateSources"].as_object().expect("对象") {
            assert!(
                value.is_string(),
                "`stateSources.{key}` 必须是字符串，实际是 {value}"
            );
        }
    }

    /// s35 判据六：`sends[].kind` 收成 `const` 的依据是**生产者的过滤器恒等**，不是措辞。
    ///
    /// 取 `filled_project()` 里**全部**发送边（该夹具同时含 `TrackToBus` / `SendToAux` 等边，
    /// 所以"只发 SendToAux"是非空读数而非空集自证），逐条要求 `kind` 等于 schema 的 `const`，
    /// 并把一条错种子的破损值喂进名册，要求红在 `$.kind` 上。
    #[test]
    fn the_sends_roster_pins_the_producer_filter_identity() {
        let project = yeban_model::samples::filled_project();
        let emits = crate::domain::engine_state::send_edges_value(&project, None);
        let items = emits.as_array().expect("发送边名册是数组");
        assert!(
            !items.is_empty(),
            "夹具必须给出至少一条发送边，否则本判据只是在数空集"
        );
        let schema = send_edge_items();
        let wanted = schema["properties"]["kind"]["const"]
            .as_str()
            .expect("`kind` 必须声明成 const 字符串");
        assert_eq!(
            wanted,
            serde_json::to_value(yeban_model::RoutingKind::SendToAux)
                .expect("单元枚举序列化不失败")
                .as_str()
                .expect("serde 名是字符串"),
            "`const` 的值必须来自模型 serde 名，⛔ 手抄"
        );
        for item in items {
            assert_eq!(
                item["kind"],
                Value::from(wanted),
                "生产者只发 `SendToAux`（那行 filter 是唯一来源），任何别的种类都是这条契约的破裂"
            );
            validate(&schema, item)
                .unwrap_or_else(|violation| panic!("真实发送边必须通过: {violation}"));
        }
        // 破损值：别的种类必须被拒，且红在点名它的路径上。
        let mut broken = items[0].clone();
        broken["kind"] = Value::from("TrackToBus");
        let violation = validate(&schema, &broken).expect_err("`kind` 写成非发送种类必须被拒");
        assert_eq!(violation.path, "$.kind", "必须红在 `$.kind`");
    }
}
