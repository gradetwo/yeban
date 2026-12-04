//! MCP 失败信封的恢复字段（T-FIX-561）。
//!
//! 保留 `code/message` 兼容形状，只往 `data` 里补：reason、定位字段、
//! received/expected、accepted/candidates、stateChanged、retryable、nextStep。

use serde_json::{Map, Value, json};

use crate::domain::Domain;
use crate::jsonrpc::{ErrorObject, INVALID_PARAMS, TOOL_NOT_FOUND};
use crate::tools::{ToolCall, ToolCallError, ToolSpec, tool, tool_names};

/// 候选清单上限。
pub const MAX_CANDIDATES: usize = 5;
/// 候选式 `accepted` 值清单上限。schema 的权威全集
/// （`supportedFormats` / `supportedKinds`）不截断，必须原样标准化。
pub const MAX_ACCEPTED: usize = 8;

/// `tools/call` 的请求层失败 → 带恢复字段的 JSON-RPC 错误。
#[must_use]
pub fn tool_call_error(
    error: &ToolCallError,
    params: Option<&Value>,
    domain: &Domain,
) -> ErrorObject {
    let (code, message) = match error {
        ToolCallError::UnknownTool { name } => (TOOL_NOT_FOUND, format!("未知工具 `{name}`")),
        other => (INVALID_PARAMS, other.to_string()),
    };
    let mut data = Map::new();
    data.insert("detail".to_owned(), Value::from(message.clone()));
    data.insert("stateChanged".to_owned(), Value::Bool(false));
    data.insert("retryable".to_owned(), Value::Bool(false));

    let params_object = params.and_then(Value::as_object);
    let tool_name = params_object
        .and_then(|object| object.get("name"))
        .and_then(Value::as_str);
    let arguments = params_object
        .and_then(|object| object.get("arguments"))
        .and_then(Value::as_object);
    let spec = tool_name.and_then(tool);

    match error {
        ToolCallError::ParamsNotAnObject => {
            reason(&mut data, "paramsMustBeObject");
            location(&mut data, "params");
            data.insert("received".to_owned(), type_name(params));
            data.insert("expected".to_owned(), Value::from("object"));
            data.insert(
                "nextStep".to_owned(),
                json!({"action": "把 params 改成 {\"name\":\"<tool>\",\"arguments\":{...}} 再调用"}),
            );
        }
        ToolCallError::MissingName => {
            reason(&mut data, "missingToolName");
            location(&mut data, "params.name");
            data.insert("expected".to_owned(), Value::from("string"));
            data.insert("nextStep".to_owned(), list_tools_next_step());
        }
        ToolCallError::MissingArguments => {
            reason(&mut data, "missingArguments");
            location(&mut data, "params.arguments");
            data.insert("expected".to_owned(), Value::from("object"));
            let template = spec.map_or_else(Map::new, |spec| minimal_arguments(spec, None, domain));
            data.insert(
                "nextStep".to_owned(),
                next_step_for_template(spec, tool_name.unwrap_or(""), template, None),
            );
        }
        ToolCallError::ArgumentsNotAnObject => {
            reason(&mut data, "argumentsMustBeObject");
            location(&mut data, "params.arguments");
            data.insert(
                "received".to_owned(),
                type_name(params_object.and_then(|object| object.get("arguments"))),
            );
            data.insert("expected".to_owned(), Value::from("object"));
            let template = spec.map_or_else(Map::new, |spec| minimal_arguments(spec, None, domain));
            data.insert(
                "nextStep".to_owned(),
                next_step_for_template(spec, tool_name.unwrap_or(""), template, None),
            );
        }
        ToolCallError::UnknownTool { name } => {
            reason(&mut data, "unknownTool");
            location(&mut data, "params.name");
            data.insert("received".to_owned(), Value::from(name.as_str()));
            let names = tool_names();
            let candidates = nearest(name, &names, MAX_CANDIDATES);
            data.insert(
                "candidates".to_owned(),
                Value::Array(
                    candidates
                        .iter()
                        .map(|candidate| Value::from(*candidate))
                        .collect(),
                ),
            );
            data.insert(
                "expected".to_owned(),
                Value::from("one of the registered yeban_* tool names"),
            );
            data.insert(
                "nextStep".to_owned(),
                candidates
                    .first()
                    .map_or_else(list_tools_next_step, |candidate| {
                        json!({
                            "action": "用最近邻工具重试；参数先按该工具的 inputSchema 补齐",
                            "tool": candidate,
                            "arguments": {}
                        })
                    }),
            );
        }
        ToolCallError::MissingParam { name } => {
            reason(&mut data, "missingParam");
            location(&mut data, format!("arguments.{name}"));
            data.insert(
                "expected".to_owned(),
                Value::from(expected_type(spec, name)),
            );
            let template =
                spec.map_or_else(Map::new, |spec| minimal_arguments(spec, arguments, domain));
            let dropped = (!template.contains_key(name)).then_some(name.as_str());
            data.insert(
                "nextStep".to_owned(),
                next_step_for_template(spec, tool_name.unwrap_or(""), template, dropped),
            );
        }
        ToolCallError::InvalidParam { name, expected } => {
            reason(&mut data, "invalidParamType");
            location(&mut data, format!("arguments.{name}"));
            data.insert(
                "received".to_owned(),
                type_name(arguments.and_then(|object| object.get(name))),
            );
            data.insert("expected".to_owned(), Value::from(*expected));
            let mut template = spec.map_or_else(Map::new, |spec| {
                corrected_argument(spec, arguments, name, domain)
            });
            // T-FIX-1112: `voiceSubdivisions`（对象）与 `voiceSubdivision`（整数）只差一个
            // `s`，错写时不能只说"期望 object"再给 `{}` —— 那会把"想给整数 2"的意图丢掉。
            // 这里同时给出单数整数写法与复数对象示例，并让 nextStep 可原样执行。
            if name == "voiceSubdivisions" && tool_name == Some("yeban_propose_section") {
                let received = arguments
                    .and_then(|object| object.get(name))
                    .and_then(Value::as_u64)
                    .filter(|value| (1..=16).contains(value));
                let value = received.unwrap_or(8);
                template.insert(name.to_owned(), json!({"Bass": value}));
                if let Some(value) = received {
                    template.insert("voiceSubdivision".to_owned(), Value::from(value));
                }
                data.insert(
                    "hint".to_owned(),
                    Value::from(format!(
                        "`{name}` 必须是**对象**（例 `{{\"Bass\": {value}}}`，按声部名给值）；\
                         若只想给全部声部同一个整数切分，请改用单数 `voiceSubdivision`: {value}\
                         （integer，1..=16）"
                    )),
                );
                data.insert(
                    "expectedShape".to_owned(),
                    json!({"voiceSubdivisions": {"Bass": value}, "voiceSubdivision": value}),
                );
            }
            let dropped = (!template.contains_key(name)).then_some(name.as_str());
            data.insert(
                "nextStep".to_owned(),
                next_step_for_template(spec, tool_name.unwrap_or(""), template, dropped),
            );
        }
        ToolCallError::ParamLengthOutOfRange { name, min, max } => {
            reason(&mut data, "paramLengthOutOfRange");
            location(&mut data, format!("arguments.{name}"));
            data.insert(
                "received".to_owned(),
                Value::from(
                    arguments
                        .and_then(|object| object.get(name))
                        .and_then(Value::as_str)
                        .map_or(0, |text| text.chars().count()),
                ),
            );
            data.insert(
                "expected".to_owned(),
                json!({"minLength": min, "maxLength": max}),
            );
            let template = spec.map_or_else(Map::new, |spec| {
                corrected_length_argument(spec, arguments, name, *min, domain)
            });
            data.insert(
                "nextStep".to_owned(),
                next_step_with_arguments(tool_name.unwrap_or(""), template),
            );
        }
        ToolCallError::ConflictingParamAlias { name, alias } => {
            reason(&mut data, "conflictingParamAlias");
            location(&mut data, format!("arguments.{alias}"));
            data.insert("received".to_owned(), Value::from(alias.as_str()));
            data.insert(
                "expected".to_owned(),
                Value::from(format!("只给 `{name}` 或 `{alias}` 其中一个")),
            );
            data.insert(
                "nextStep".to_owned(),
                json!({
                    "action": format!("删掉 `{alias}` 或 `{name}` 中一个；两者值不同时不猜"),
                }),
            );
        }
        ToolCallError::UnknownParam { name } => {
            reason(&mut data, "unknownParam");
            location(&mut data, format!("arguments.{name}"));
            data.insert("received".to_owned(), Value::from(name.as_str()));
            let accepted = spec.map_or_else(Vec::new, |spec| {
                spec.all_params()
                    .iter()
                    .flat_map(|param| {
                        std::iter::once(param.name.to_owned())
                            .chain(param.aliases.iter().map(|alias| (*alias).to_owned()))
                    })
                    .collect::<Vec<_>>()
            });
            let accepted_refs: Vec<&str> = accepted.iter().map(String::as_str).collect();
            let candidates = nearest(name, &accepted_refs, MAX_CANDIDATES);
            data.insert(
                "accepted".to_owned(),
                Value::Array(
                    accepted
                        .iter()
                        .take(MAX_ACCEPTED)
                        .map(|value| Value::from(value.as_str()))
                        .collect(),
                ),
            );
            let candidates = if tool_name == Some("yeban_propose_section") && name == "seed" {
                // `seed` 不是拼写错误，而是两种生成种子的旧名/泛称：编辑距离
                // 找不到 `melodySeed`/`harmonySeed`（差距 > 4），但这里必须把它们
                // 作为真正的替代项广播，否则调用方只看到 `bars`/`scale`。
                vec!["melodySeed", "harmonySeed"]
            } else {
                candidates
            };
            data.insert(
                "candidates".to_owned(),
                Value::Array(
                    candidates
                        .iter()
                        .map(|candidate| Value::from(*candidate))
                        .collect(),
                ),
            );
            data.insert(
                "expected".to_owned(),
                Value::from("one of accepted argument names"),
            );
            let template = spec.map_or_else(Map::new, |spec| {
                minimal_arguments_without(spec, arguments, name, domain)
            });
            let mut next = next_step_for_template(spec, tool_name.unwrap_or(""), template, None);
            if tool_name == Some("yeban_propose_section") && name == "seed" {
                next["action"] = Value::from(
                    "本工具没有裸 `seed`：旋律/和声随机性分别由 `melodySeed`/`harmonySeed` 驱动，同参数+同种子可重现；已从修正参数删掉 `seed`。",
                );
            }
            data.insert("nextStep".to_owned(), next);
        }
    }

    normalize_error_data(&mut data);
    ErrorObject::new(code, message).with_data(Value::Object(data))
}

/// 领域失败（`ToolResponse.status == "error"`）→ 就地补恢复字段。
pub fn enrich_tool_value(mut value: Value, call: &ToolCall, domain: &Domain) -> Value {
    if value.get("status").and_then(Value::as_str) != Some("error") {
        return value;
    }
    let Some(error) = value.get_mut("error").and_then(Value::as_object_mut) else {
        return value;
    };
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let data_value = error
        .entry("data")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(data) = data_value.as_object_mut() else {
        return value;
    };
    // T-FIX-1101：NO_ACTIVE_PROJECT 的 detail 补一句同义说明 —— 活跃工程是
    // 每进程独立持有的运行态，换会话须先在本进程 open_project。让客户端在
    // 错误里就能读到会话作用域，不必另查工具描述。⛔ 不改会话语义。
    let detail = if code == "NO_ACTIVE_PROJECT" {
        format!("{}。{}", message, crate::tools::STDIO_SESSION_SCOPE_NOTE)
    } else {
        message
    };
    data.insert("detail".to_owned(), Value::from(detail));
    data.entry("reason".to_owned())
        .or_insert_with(|| Value::from(reason_for_code(&code)));
    data.entry("stateChanged".to_owned())
        .or_insert(Value::Bool(false));
    data.entry("retryable".to_owned())
        .or_insert(Value::Bool(false));
    // `createAndSample` 是双参数冲突，领域层只给了 `sample` 值；补一个定位字段，
    // 让恢复信封与其它参数错误一样可定位（也便于判据钉住坏值确实在 sample 上）。
    if data.get("reason").and_then(Value::as_str) == Some("createAndSample")
        && !data.contains_key("field")
    {
        location(data, "sample");
    }

    let path = infer_path(&code, data, call);
    if !data.contains_key("path")
        && !data.contains_key("field")
        && let Some(path) = path.as_deref()
    {
        location(data, path);
    }
    let received = data
        .get("received")
        .cloned()
        .or_else(|| data.get("value").cloned())
        .or_else(|| {
            data.get("supportedKinds")
                .and_then(|_| unknown_ops_kind(call, data))
                .map(|(_, kind)| Value::from(kind))
        })
        .or_else(|| {
            path.as_deref()
                .and_then(|path| argument_at(call, path))
                .cloned()
        })
        .unwrap_or(Value::Null);
    data.entry("received".to_owned()).or_insert(received);
    if let Some(expected) = expected_for(&code, data, call, path.as_deref()) {
        data.insert("expected".to_owned(), expected);
    }

    // 截断标记必须在 `accepted` 写进 `data` **之前**算出来：`accepted_source_values`
    // 按键名顺序找完整清单，一旦 `accepted` 已入表就会先命中它自己的 8 项，
    // 误判为“未截断”。（原补丁也是先算来源再写 accepted；本处沿用同一顺序。）
    let (accepted_all, accepted_key) = accepted_source_values(data, call, path.as_deref());
    let accepted: Vec<Value> =
        if matches!(accepted_key, Some("supportedFormats" | "supportedKinds")) {
            accepted_all.clone()
        } else {
            accepted_all.iter().take(MAX_ACCEPTED).cloned().collect()
        };
    if !accepted.is_empty() && !data.contains_key("accepted") {
        data.insert("accepted".to_owned(), Value::Array(accepted.clone()));
        if accepted_all.len() > accepted.len() {
            data.insert("acceptedTotal".to_owned(), Value::from(accepted_all.len()));
            data.insert("acceptedTruncated".to_owned(), Value::Bool(true));
            if let Some(key) = accepted_key {
                data.insert("acceptedSource".to_owned(), Value::from(key));
            }
        }
    }
    let candidates = entity_candidates(&code, data, domain);
    if !candidates.is_empty() && !data.contains_key("candidates") {
        data.insert(
            "candidates".to_owned(),
            Value::Array(candidates.into_iter().take(MAX_CANDIDATES).collect()),
        );
    }
    if !data.contains_key("nextStep") {
        data.insert(
            "nextStep".to_owned(),
            next_step_for_domain(call, &code, data, path.as_deref(), &accepted, domain),
        );
    }
    normalize_error_data(data);
    value
}

/// 实现级 JSON-RPC 失败 → 也补最小恢复字段（不伪装成领域失败）。
#[must_use]
pub fn enrich_impl_error(mut error: ErrorObject, call: &ToolCall) -> ErrorObject {
    let mut data = error
        .data
        .take()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    data.entry("reason".to_owned())
        .or_insert(Value::from("implementationError"));
    data.entry("stateChanged".to_owned())
        .or_insert(Value::Bool(false));
    data.entry("retryable".to_owned())
        .or_insert(Value::Bool(true));
    data.entry("detail".to_owned())
        .or_insert(Value::from(error.message.clone()));
    data.entry("nextStep".to_owned()).or_insert(json!({
        "action": format!("先查 error.data.detail；确认宿主/平台条件后重试 {}", call.tool.name)
    }));
    normalize_error_data(&mut data);
    error.with_data(Value::Object(data))
}

/// 无法确定真实工具名时的唯一恢复形状：明确要求先列工具。
///
/// `tools/list` 是 JSON-RPC 方法，⛔ 不是 `tools/call` 的工具名；不能把它塞进
/// `nextStep.tool` 让调用方按工具重试（那会再次得到 `unknownTool`）。
fn list_tools_next_step() -> Value {
    json!({
        "action": "先调用 tools/list 取已注册的 yeban_* 工具名，再按真实工具名重试",
        "method": "tools/list",
        "arguments": {}
    })
}

fn reason(data: &mut Map<String, Value>, value: &str) {
    data.insert("reason".to_owned(), Value::from(value));
}

fn location(data: &mut Map<String, Value>, path: impl Into<String>) {
    let path = path.into();
    data.insert("field".to_owned(), Value::from(path.clone()));
    data.insert("path".to_owned(), Value::from(path));
}

/// T-FIX-2003011：`error.data` 的统一形状出口归一化。
///
/// 上游核查（T-FIX-2002325）指出 error.data 的形状在多条路径上不一致：
/// `candidates` 既有裸字符串又有 `{id,name}` 对象、`nextStep` 有一个构造点缺
/// `action`、`location` 有单写 field/path 的出口。本函数在所有恢复信封的
/// **出海口**把这些收敛为一种口径，⛔ 不新增/删除既有业务键（保留 153 条
/// reason 键集语义，见 `fault_vocabulary.rs`）：
///
/// - `candidates[]`：裸字符串 `s` ⇒ `{"id": s, "name": s}`；对象原样保留；
/// - `nextStep`：缺 `action` 的对象补一条通用行动说明；
/// - `location`：只有 field/path 之一时补另一个同值；
/// - `retryable`/`stateChanged`：已是 boolean（各出口保证），此处不改语义。
///
/// 所有错误通道（`tool_call_error` / `enrich_tool_value` / `enrich_impl_error`）
/// 都在返回前调用它，故 JSON-RPC error 与带内 ToolResponse.error 的形状一致。
pub fn normalize_error_data(data: &mut Map<String, Value>) {
    // ① candidates 统一为对象元素。
    if let Some(Value::Array(items)) = data.get_mut("candidates") {
        for item in items.iter_mut() {
            if let Some(name) = item.as_str() {
                let id = name.to_owned();
                *item = json!({"id": id, "name": name});
            }
        }
    }
    // ② nextStep 统一为含 action 的对象。
    if let Some(next) = data.get_mut("nextStep").and_then(Value::as_object_mut)
        && !next.contains_key("action")
    {
        next.insert(
            "action".to_owned(),
            Value::from("按 error.data 的 reason/field/received/expected 修正后重试"),
        );
    }
    // ③ location 统一：field/path 成对同值。
    match (data.get("field").cloned(), data.get("path").cloned()) {
        (Some(field), None) => {
            data.insert("path".to_owned(), field);
        }
        (None, Some(path)) => {
            data.insert("field".to_owned(), path);
        }
        _ => {}
    }
}

fn reason_for_code(code: &str) -> String {
    match code {
        "NO_ACTIVE_PROJECT" => "noActiveProject".to_owned(),
        "TRACK_NOT_FOUND" => "trackNotFound".to_owned(),
        "CLIP_NOT_FOUND" => "clipNotFound".to_owned(),
        "PROPOSAL_NOT_FOUND" => "proposalNotFound".to_owned(),
        "STYLE_NOT_FOUND" => "styleNotFound".to_owned(),
        "ENTITY_NOT_FOUND" => "entityNotFound".to_owned(),
        "INVALID_PARAMETER_RANGE" => "invalidParameterRange".to_owned(),
        "OUT_OF_RANGE" => "outOfRange".to_owned(),
        "CONFLICT" => "conflict".to_owned(),
        "PERMISSION_DENIED" => "permissionDenied".to_owned(),
        "BUSY" => "busy".to_owned(),
        other => {
            let mut result = String::new();
            for (index, word) in other.split('_').enumerate() {
                if index == 0 {
                    result.push_str(&word.to_ascii_lowercase());
                } else {
                    let mut chars = word.chars();
                    if let Some(first) = chars.next() {
                        result.push(first);
                        result.push_str(&chars.as_str().to_ascii_lowercase());
                    }
                }
            }
            result
        }
    }
}

fn infer_path(code: &str, data: &Map<String, Value>, call: &ToolCall) -> Option<String> {
    if let Some(path) = data
        .get("path")
        .or_else(|| data.get("field"))
        .and_then(Value::as_str)
    {
        return Some(path.to_owned());
    }
    let reason = data.get("reason").and_then(Value::as_str).unwrap_or("");
    match code {
        "TRACK_NOT_FOUND" => Some("trackId".to_owned()),
        "CLIP_NOT_FOUND" => Some("clipId".to_owned()),
        "PROPOSAL_NOT_FOUND" => Some("proposalId".to_owned()),
        "ENTITY_NOT_FOUND" => match reason {
            "trackNotFound" => Some("trackId".to_owned()),
            "clipNotFound" => Some("clipId".to_owned()),
            "sceneNotFound" => Some("sceneId".to_owned()),
            "sectionNotFound" => Some("sectionId".to_owned()),
            _ => None,
        },
        "STYLE_NOT_FOUND" => Some("stylePreset".to_owned()),
        "NO_ACTIVE_PROJECT" => Some("project".to_owned()),
        _ if data.contains_key("supportedFormats") => Some("format".to_owned()),
        _ if data.contains_key("supportedKinds") => Some(unknown_ops_kind(call, data).map_or_else(
            || "ops[].kind".to_owned(),
            |(index, _)| format!("ops[{index}].kind"),
        )),
        _ => {
            let key = data
                .get("key")
                .and_then(Value::as_str)
                .or_else(|| data.get("parameter").and_then(Value::as_str))?;
            if call.arguments.contains_key(key) {
                Some(key.to_owned())
            } else {
                None
            }
        }
    }
}

fn expected_type(spec: Option<&ToolSpec>, name: &str) -> &'static str {
    spec.and_then(|spec| spec.param(name))
        .map_or("value of the declared type", |param| param.json_type)
}

fn expected_for(
    code: &str,
    data: &Map<String, Value>,
    call: &ToolCall,
    path: Option<&str>,
) -> Option<Value> {
    if let Some(expected) = data.get("expected") {
        // T-FIX-2005352：领域层预填的通用 expected 不得盖住已发布的 oneOf 形状。
        // 只对**逐字命中**的两个通用文案做规范化，避免把其它字符串 expected
        // 静默近似成枚举；清单缺失/为空时原样保留，交给上游判据响亮失败。
        if let Some(text) = expected.as_str() {
            let source = match text {
                "one of supportedFormats" => Some("supportedFormats"),
                "one of supportedKinds" => Some("supportedKinds"),
                _ => None,
            };
            if let Some(source) = source
                && let Some(values) = data.get(source).and_then(Value::as_array)
                && !values.is_empty()
            {
                return Some(json!({"oneOf": values}));
            }
        }
        return Some(expected.clone());
    }
    match code {
        "TRACK_NOT_FOUND" | "CLIP_NOT_FOUND" | "PROPOSAL_NOT_FOUND" | "ENTITY_NOT_FOUND" => {
            Some(Value::from("id of an existing entity"))
        }
        "STYLE_NOT_FOUND" => Some(Value::from("one of accepted stylePreset values")),
        "NO_ACTIVE_PROJECT" => Some(Value::from("an opened project")),
        "OUT_OF_RANGE" => {
            // ⛔ 不得产出 `{min:null,max:null}`：这种"空区间"既不指明下界也不指明
            // 上界，对调用方毫无可操作性。只有实际给出 min/max 之一时才构造区间
            // 对象；两者都缺失时退化为可读的字符串约束描述。
            let min = data.get("min").filter(|v| !v.is_null()).cloned();
            let max = data.get("max").filter(|v| !v.is_null()).cloned();
            match (min, max) {
                (Some(min), Some(max)) => Some(json!({"min": min, "max": max})),
                (Some(min), None) => Some(json!({"min": min})),
                (None, Some(max)) => Some(json!({"max": max})),
                (None, None) => Some(Value::from("a value within the allowed range")),
            }
        }
        "INVALID_PARAMETER_RANGE" => {
            let accepted = accepted_values(data, call, path);
            if accepted.is_empty() {
                Some(Value::from("a value that satisfies the tool schema"))
            } else {
                Some(json!({"oneOf": accepted}))
            }
        }
        _ => None,
    }
}

fn accepted_values(data: &Map<String, Value>, call: &ToolCall, path: Option<&str>) -> Vec<Value> {
    let (values, key) = accepted_source_values(data, call, path);
    // supportedFormats/supportedKinds 是领域层已发布的 schema 全集：原样复制，不截断。
    if matches!(key, Some("supportedFormats" | "supportedKinds")) {
        return values;
    }
    values.into_iter().take(MAX_ACCEPTED).collect()
}

/// 完整候选来源：优先用错误载荷里已有的清单，其次用工具 schema 的 enum。
/// 返回 `(完整候选, 载荷里承载完整清单的键名)`；键名为 `None` 表示候选来自
/// schema enum，调用方不能把 `accepted` 里截断后的 8 项冒充完整集合。
fn accepted_source_values(
    data: &Map<String, Value>,
    call: &ToolCall,
    path: Option<&str>,
) -> (Vec<Value>, Option<&'static str>) {
    // 这两组键是领域层已经发布的 schema 全集，不是最近邻候选：原样复制，
    // 不套 `MAX_ACCEPTED`，否则 `ops.kind` 这类 62 项清单会被截成 8 项。
    for key in ["supportedFormats", "supportedKinds"] {
        if let Some(array) = data.get(key).and_then(Value::as_array) {
            return (array.clone(), Some(key));
        }
    }
    for key in [
        "accepted",
        "allowed",
        "availablePresets",
        "allowedLicenses",
        "availableSelectors",
        "supportedValues",
        "validValues",
    ] {
        if let Some(value) = data.get(key) {
            if let Some(array) = value.as_array() {
                return (array.clone(), Some(key));
            }
            if value.is_string() || value.is_number() {
                return (vec![value.clone()], Some(key));
            }
        }
    }
    let Some(path) = path else {
        return (Vec::new(), None);
    };
    let field = path.rsplit('.').next().unwrap_or(path);
    (
        call.tool
            .param(field)
            .and_then(|param| param.enum_values)
            .map(|values| values().into_iter().map(Value::from).collect())
            .unwrap_or_default(),
        None,
    )
}

/// 在 `ops` 中定位第一个不在 `supportedKinds` 里的 `kind`。
fn unknown_ops_kind(call: &ToolCall, data: &Map<String, Value>) -> Option<(usize, String)> {
    let supported = data.get("supportedKinds")?.as_array()?;
    let ops = call.arguments.get("ops")?.as_array()?;
    ops.iter().enumerate().find_map(|(index, op)| {
        let kind = op.get("kind")?.as_str()?;
        if supported.iter().any(|value| value.as_str() == Some(kind)) {
            None
        } else {
            Some((index, kind.to_owned()))
        }
    })
}

fn entity_candidates(code: &str, data: &Map<String, Value>, domain: &Domain) -> Vec<Value> {
    if let Some(candidates) = data.get("candidates").and_then(Value::as_array) {
        return candidates.iter().take(MAX_CANDIDATES).cloned().collect();
    }
    if let Some(known) = data.get("knownProposals").and_then(Value::as_array) {
        return known
            .iter()
            .take(MAX_CANDIDATES)
            .map(|proposal| {
                json!({
                    "id": proposal.get("proposalId").cloned().unwrap_or(Value::Null),
                    "name": proposal.get("title").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
    }
    let Some(project) = domain.active_project() else {
        return Vec::new();
    };
    match code {
        "TRACK_NOT_FOUND" => project
            .tracks
            .values()
            .take(MAX_CANDIDATES)
            .map(|track| {
                json!({
                    "id": track.id.to_canonical_string(),
                    "name": track.name,
                })
            })
            .collect(),
        "CLIP_NOT_FOUND" => project
            .tracks
            .values()
            .flat_map(|track| {
                track.clips.values().map(|placement| {
                    json!({
                        "id": placement.clip_id.to_canonical_string(),
                        "name": format!("{} · {}", track.name, placement.start_tick),
                    })
                })
            })
            .take(MAX_CANDIDATES)
            .collect(),
        "PROPOSAL_NOT_FOUND" => domain
            .open_proposals()
            .into_iter()
            .take(MAX_CANDIDATES)
            .map(|proposal| {
                json!({
                    "id": proposal.id.to_canonical_string(),
                    "name": proposal.title,
                })
            })
            .collect(),
        "ENTITY_NOT_FOUND" => match data.get("reason").and_then(Value::as_str) {
            Some("trackNotFound") => project
                .tracks
                .values()
                .take(MAX_CANDIDATES)
                .map(|track| {
                    json!({
                        "id": track.id.to_canonical_string(),
                        "name": track.name,
                    })
                })
                .collect(),
            Some("sceneNotFound") => project
                .scenes
                .values()
                .take(MAX_CANDIDATES)
                .map(|scene| {
                    json!({
                        "id": scene.id.to_canonical_string(),
                        "name": scene.name,
                    })
                })
                .collect(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// 从缺字段的 `detail` 文案里取 `(字段名, 期望类型)`。
///
/// 领域层的 `notes::missing()` 刻意**不带 data**（`Fault` 的既有形状不能为一个
/// 恢复提示改契约）；`enrich_tool_value` 已把同一条 message 写进 `data.detail`，
/// 恢复层因此只读文案、不反向依赖领域层加字段。文案由 `notes::missing()`
/// 单点生成：`缺少 `{field}`（期望 {expected}）`。
fn missing_field_from_detail(detail: &str) -> Option<(String, String)> {
    let rest = detail.strip_prefix("缺少 `")?;
    let (field, tail) = rest.split_once("`（期望 ")?;
    let expected = tail.strip_suffix('）')?;
    if field.is_empty() || expected.is_empty() {
        return None;
    }
    Some((field.to_owned(), expected.to_owned()))
}

/// 从 detail 里取第一段反引号包裹的名字（通常是被拒的字段名）。
fn first_backticked(detail: &str) -> Option<&str> {
    let rest = detail.strip_prefix('`')?;
    let end = rest.find('`')?;
    let name = &rest[..end];
    if name.is_empty() { None } else { Some(name) }
}

/// 从 detail 的 `min..=max` 片段解析数值区间（不引入正则依赖）。
fn range_from_detail(detail: &str) -> Option<(f64, f64)> {
    let pos = detail.find("..=")?;
    let before = &detail[..pos];
    let after = &detail[pos + 3..];
    let left: String = before
        .chars()
        .rev()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let right: String = after
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect();
    let min = left.parse::<f64>().ok()?;
    let max = right.parse::<f64>().ok()?;
    (min <= max).then_some((min, max))
}

/// 净化 `nextStep.arguments`：绝不把刚被拒的坏值原样回带。
///
/// 返回覆盖后的 `action`；返回 `None` 表示本 reason 无专门净化，沿用通用文案。
fn sanitize_next_step_arguments(
    call: &ToolCall,
    data: &Map<String, Value>,
    template: &mut Map<String, Value>,
) -> Option<String> {
    let reason = data.get("reason").and_then(Value::as_str).unwrap_or("");
    let detail = data.get("detail").and_then(Value::as_str).unwrap_or("");
    match reason {
        "createAndSample" => {
            // 用户意图是新建空工程（`create:true`），冲突的 `sample` 才是坏值。
            template.remove("sample");
            Some("已移除与 create:true 冲突的 sample；按本模板新建空工程重试".to_owned())
        }
        "invalidParameterRange" => {
            let key = data
                .get("field")
                .and_then(Value::as_str)
                .or_else(|| first_backticked(detail))?;
            let (min, max) = range_from_detail(detail)?;
            let current = template.get(key).and_then(Value::as_f64).unwrap_or(min);
            let fixed = current.clamp(min, max);
            let value = if min.fract() == 0.0 && max.fract() == 0.0 && fixed.fract() == 0.0 {
                json!(fixed as i64)
            } else {
                json!(fixed)
            };
            template.insert(key.to_owned(), value.clone());
            Some(format!(
                "已将 `{key}` 从越界值修正为 {value}（合法区间 {min}..={max}）；按本模板重试"
            ))
        }
        "createRequiresAddOps" => {
            let allowed: Vec<String> = data
                .get("supportedKindsWhenCreating")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_else(|| {
                    ["add", "setTrackName", "setTrackColor"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                });
            let ops = template.get("ops").and_then(Value::as_array).cloned()?;
            let mut fixed = Vec::new();
            for op in ops {
                let kind = op.get("kind").and_then(Value::as_str).unwrap_or("");
                if allowed.iter().any(|item| item == kind) {
                    fixed.push(op);
                    continue;
                }
                if (kind == "addNotes" || kind == "addChord")
                    && let Some(notes) = op.get("notes").and_then(Value::as_array)
                {
                    for note in notes {
                        fixed.push(json!({"kind": "add", "note": note}));
                    }
                }
            }
            if fixed.is_empty() {
                fixed.push(json!({
                    "kind": "add",
                    "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}
                }));
            }
            template.insert("ops".to_owned(), Value::Array(fixed));
            Some(format!(
                "已把 create:true 下非法的 {} 展开为合法的 add 数组；按本模板重试",
                data.get("received")
                    .and_then(Value::as_str)
                    .unwrap_or("音符批量 op")
            ))
        }
        _ => {
            let _ = call;
            None
        }
    }
}

/// T-FIX-1103：nextStep 的 `arguments` 里只要有占位符，就必须显式标记
/// `needsReplacement` / `placeholders`，并在 action 里写明「不可原样重放」。
/// 执行面（`domain::plan`）随后响亮拒绝含占位符的参数。
fn mark_placeholders(mut next: Value) -> Value {
    let Some(obj) = next.as_object_mut() else {
        return next;
    };
    let Some(args) = obj.get("arguments").cloned() else {
        return next;
    };
    let mut fields = Vec::new();
    collect_placeholder_paths("", &args, &mut fields);
    if fields.is_empty() {
        return next;
    }
    obj.insert("needsReplacement".to_owned(), Value::Bool(true));
    obj.insert(
        "placeholders".to_owned(),
        Value::Array(fields.iter().map(|f| Value::from(f.as_str())).collect()),
    );
    let note = format!(
        "⛔ arguments 里的占位符（{}）必须替换成真实值后才能调用；不要原样重放，执行面会拒绝",
        fields.join(", ")
    );
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    obj.insert(
        "action".to_owned(),
        Value::from(if action.is_empty() {
            note
        } else {
            format!("{action}；{note}")
        }),
    );
    next
}

fn collect_placeholder_paths(prefix: &str, value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) if is_placeholder(text) => out.push(prefix.to_owned()),
        Value::Object(map) => {
            for (key, child) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                collect_placeholder_paths(&path, child, out);
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                collect_placeholder_paths(&format!("{prefix}[{index}]"), child, out);
            }
        }
        _ => {}
    }
}

/// T-FIX-1103：占位符判定的唯一事实源。保守匹配 `<replace>` / `<project path>`
/// 以及全小写单词组成的尖括号 token（如 `<track id>`），⛔ 不把普通含尖括号的
/// 字符串（例如歌词）误判为占位符。
#[must_use]
pub fn is_placeholder(value: &str) -> bool {
    placeholder_token(value).is_some()
}

/// 从任意字符串里取出第一个占位符 token（如路径 `/tmp/x/<replace>` → `<replace>`）。
#[must_use]
pub fn placeholder_token(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    for start in 0..bytes.len() {
        if bytes[start] != b'<' {
            continue;
        }
        let Some(rel) = value[start + 1..].find('>') else {
            continue;
        };
        let end = start + 1 + rel;
        let inner = &value[start + 1..end];
        if !inner.is_empty()
            && inner
                .chars()
                .all(|c| c.is_ascii_lowercase() || c == ' ' || c == '-' || c == '_')
        {
            return Some(value[start..=end].to_owned());
        }
    }
    None
}

/// 在工具实参里找第一个占位符；返回（字段路径，占位符原文）。
#[must_use]
pub fn find_placeholder_argument(arguments: &Map<String, Value>) -> Option<(String, String)> {
    fn walk(prefix: &str, value: &Value) -> Option<(String, String)> {
        match value {
            Value::String(text) if is_placeholder(text) => Some((
                prefix.to_owned(),
                placeholder_token(text).unwrap_or_else(|| text.clone()),
            )),
            Value::Object(map) => map.iter().find_map(|(key, child)| {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                walk(&path, child)
            }),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .find_map(|(index, child)| walk(&format!("{prefix}[{index}]"), child)),
            _ => None,
        }
    }
    arguments.iter().find_map(|(key, value)| walk(key, value))
}

fn next_step_for_domain(
    call: &ToolCall,
    code: &str,
    data: &Map<String, Value>,
    path: Option<&str>,
    accepted: &[Value],
    domain: &Domain,
) -> Value {
    mark_placeholders(next_step_for_domain_inner(
        call, code, data, path, accepted, domain,
    ))
}

fn next_step_for_domain_inner(
    call: &ToolCall,
    code: &str,
    data: &Map<String, Value>,
    path: Option<&str>,
    accepted: &[Value],
    domain: &Domain,
) -> Value {
    let missing = data
        .get("missingField")
        .and_then(Value::as_str)
        .map(|field| {
            let expected = data
                .get("missingFieldExpected")
                .and_then(Value::as_str)
                .unwrap_or("该字段声明的类型");
            (field.to_owned(), expected.to_owned())
        })
        .or_else(|| {
            data.get("detail")
                .and_then(Value::as_str)
                .and_then(missing_field_from_detail)
        });
    if let Some((field, expected)) = missing {
        let template = minimal_arguments(call.tool, Some(&call.arguments), domain);
        // 操作层缺字段的模板**不能**假装可直接执行：`minimal_arguments` 只补顶层
        // 必填，`ops` 元素里缺的键仍原样回显。这里把「手补哪个键」写进 action，
        // 与工具参数层 `missingParam` 的“最小合法模板可直接执行”明确分口径。
        return json!({
            "tool": call.tool.name,
            "arguments": template,
            "action": format!(
                "在 `ops` 元素中手补缺失键 `{field}`（期望 {expected}）后重试；不要原样重放本次模板"
            )
        });
    }
    if data.get("reason").and_then(Value::as_str) == Some("opsValidationFailed") {
        let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
        template.insert("ops".to_owned(), json!([{"kind": "setTempo", "bpm": 120}]));
        return json!({
            "tool": call.tool.name,
            "arguments": template,
            "action": "按 error.data.errors[] 的 opIndex/field 修正每一条后重试"
        });
    }
    if data.contains_key("supportedKinds") {
        let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
        template.insert("ops".to_owned(), minimal_ops_argument());
        return json!({
            "tool": call.tool.name,
            "arguments": template,
            "action": "把 `ops` 里的未知 `kind` 换成 accepted 中的一个；模板给的是最小可执行 add，其他 kind 按 schema 补齐"
        });
    }
    // T-FIX-1737：实体找不到时，先看是否存在**未合并提案**——新建的轨/片段只活在
    // `ai/proposal-*` 分支，按通用"先读当前工程"重试必然再撞同一堵墙。此时 nextStep
    // 必须直接指向 `yeban_merge_proposal`，并把 proposalId 列成可执行实参。
    if code == "ENTITY_NOT_FOUND" {
        let open = domain.open_proposals();
        if !open.is_empty() {
            let ids: Vec<String> = open
                .iter()
                .map(|proposal| proposal.id.to_canonical_string())
                .collect();
            let mut arguments = Map::new();
            arguments.insert("proposalId".to_owned(), Value::from(ids[0].clone()));
            let mut next = json!({
                "tool": "yeban_merge_proposal",
                "arguments": arguments,
                "action": format!(
                    "该实体只存在于未合并提案（编排分支 `ai/proposal-*`），不在当前工程；先按 proposalId 合并再重试。未合并提案: {}",
                    ids.join(", ")
                ),
            });
            if let Some(object) = next.as_object_mut() {
                object.insert(
                    "proposalIds".to_owned(),
                    Value::from(
                        open.iter()
                            .map(|proposal| {
                                json!({
                                    "proposalId": proposal.id.to_canonical_string(),
                                    "title": proposal.title,
                                })
                            })
                            .collect::<Vec<_>>(),
                    ),
                );
            }
            return next;
        }
    }
    match code {
        "TRACK_NOT_FOUND" | "CLIP_NOT_FOUND" | "ENTITY_NOT_FOUND" => json!({
            "tool": "yeban_query_project",
            "arguments": {},
            "action": "先读当前工程的 entities/tracks/clips，确认目标 id 后重试"
        }),
        "PROPOSAL_NOT_FOUND" => json!({
            "tool": "yeban_list_proposals",
            "arguments": {},
            "action": "先列未合并提案，确认 proposalId 后重试"
        }),
        "NO_ACTIVE_PROJECT" => json!({
            "tool": "yeban_open_project",
            "arguments": {"path": "<project path>"},
            "action": "先打开目标工程；还没有工程时用同一工具的 `create: true` 新建一个，再调用"
        }),
        "STYLE_NOT_FOUND" => {
            if accepted.is_empty() {
                json!({"tool": "yeban_query_project", "arguments": {}, "action": "先查工程可用样式"})
            } else {
                next_step_with_arguments(
                    call.tool.name,
                    corrected_with_value(call, path, accepted[0].clone()),
                )
            }
        }
        "INVALID_PARAMETER_RANGE" if !accepted.is_empty() && path.is_some() => with_hint_action(
            next_step_with_arguments(
                call.tool.name,
                corrected_with_value(call, path, accepted[0].clone()),
            ),
            data,
        ),
        _ => {
            let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
            let action = sanitize_next_step_arguments(call, data, &mut template)
                .or_else(|| {
                    data.get("hint")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| {
                    "按 error.data 的 reason/field/received/expected 修正后重试".to_owned()
                });
            json!({
                "tool": call.tool.name,
                "arguments": Value::Object(template),
                "action": action
            })
        }
    }
}

fn next_step_with_arguments(tool_name: &str, arguments: Map<String, Value>) -> Value {
    json!({
        "tool": tool_name,
        "arguments": Value::Object(arguments),
    })
}

/// 已按候选值修好参数时，仍要把领域层给出的下一步动作带进 `nextStep.action`。
fn with_hint_action(mut step: Value, data: &Map<String, Value>) -> Value {
    if step.get("action").is_none()
        && let Some(hint) = data.get("hint").and_then(Value::as_str)
    {
        step["action"] = Value::from(hint);
    }
    step
}

/// 请求层 nextStep：模板缺必填键时（`placeholder` 给不出可执行的值），
/// 或被纠正的参数本身被留空时，在 action 里点名缺的键并说明原因，
/// 而不是假装模板可直接执行。
fn next_step_for_template(
    spec: Option<&ToolSpec>,
    tool_name: &str,
    template: Map<String, Value>,
    dropped: Option<&str>,
) -> Value {
    let Some(spec) = spec else {
        return next_step_with_arguments(tool_name, template);
    };
    if let Some(name) = dropped {
        return next_step_with_action(tool_name, template, omitted_param_note(spec, name));
    }
    match omitted_required(spec, &template) {
        Some(note) => next_step_with_action(tool_name, template, note),
        None => next_step_with_arguments(tool_name, template),
    }
}

fn next_step_with_action(tool_name: &str, arguments: Map<String, Value>, action: String) -> Value {
    json!({
        "tool": tool_name,
        "arguments": Value::Object(arguments),
        "action": action,
    })
}

/// 模板里缺失的第一个必填参数及其说明；齐全时返回 `None`。
fn omitted_required(spec: &ToolSpec, template: &Map<String, Value>) -> Option<String> {
    spec.required_params()
        .into_iter()
        .find(|param| !template.contains_key(param.name))
        .map(|param| omitted_param_note(spec, param.name))
}

fn omitted_param_note(spec: &ToolSpec, name: &str) -> String {
    match (spec.name, name) {
        ("yeban_set_macro", "trackId") => "模板里没有 `trackId`：当前工程没有带宏的音轨，无法为 `yeban_set_macro` 补一个可执行的 `trackId`；请先确认目标音轨有宏再填 `trackId` 后重试；不要原样重放本次模板"
            .to_owned(),
        ("yeban_render_master", "targetLufs") => "模板里没有 `targetLufs`：给不出区间内且一定可达的目标值（可达性取决于内容的实测响度与真峰值上限）；本次模板可直接执行（不设目标、只报实测读数）；要设目标请在重试时补 [-70, 0] 内的数字，目标过高可能因真峰值上限够不着"
            .to_owned(),
        _ => format!(
            "模板里没有 `{name}`：当前工程/状态给不出可执行的该参数值；请手补 `{name}` 后重试；不要原样重放本次模板"
        ),
    }
}

fn corrected_with_value(call: &ToolCall, path: Option<&str>, value: Value) -> Map<String, Value> {
    let mut arguments = call.arguments.clone();
    if let Some(path) = path {
        let key = path
            .strip_prefix("arguments.")
            .unwrap_or(path)
            .rsplit('.')
            .next()
            .unwrap_or(path);
        arguments.insert(key.to_owned(), value);
    }
    arguments
}

fn corrected_argument(
    spec: &ToolSpec,
    arguments: Option<&Map<String, Value>>,
    name: &str,
    domain: &Domain,
) -> Map<String, Value> {
    let mut template = minimal_arguments(spec, arguments, domain);
    if let Some(param) = spec.param(name) {
        // `placeholder` 对 array 返回 `[]`；ops 必须换成可执行最小模板，
        // 否则 corrected_argument 会把 minimal_arguments 刚补好的模板又覆写回空数组。
        if spec.name == "yeban_edit_notes" && name == "ops" {
            template.insert(name.to_owned(), minimal_ops_argument());
        } else if let Some(value) = placeholder(spec, param, domain) {
            template.insert(name.to_owned(), value);
        } else {
            // 给不出可执行的值时宁可不填，也不要留一个必败的值；
            // 模板缺必填键时由 `next_step_for_template` 在 action 里说明。
            template.remove(name);
        }
    }
    template
}

fn corrected_length_argument(
    spec: &ToolSpec,
    arguments: Option<&Map<String, Value>>,
    name: &str,
    min: Option<usize>,
    domain: &Domain,
) -> Map<String, Value> {
    let mut template = minimal_arguments(spec, arguments, domain);
    template.insert(
        name.to_owned(),
        Value::from("x".repeat(min.unwrap_or(1).max(1))),
    );
    template
}

fn minimal_arguments_without(
    spec: &ToolSpec,
    arguments: Option<&Map<String, Value>>,
    unknown: &str,
    domain: &Domain,
) -> Map<String, Value> {
    let mut template = minimal_arguments(spec, arguments, domain);
    template.remove(unknown);
    template
}

/// `yeban_edit_notes` 的 `ops` 最小可执行模板：一条合法的 `add` 音符操作。
/// ⛔ 不能用空数组——领域层 `parse_ops` 对 `ops:[]` 响亮拒绝，
/// 而 nextStep 原样重放空数组会形成「错误→按提示重试→再错误」的自愈死循环。
fn minimal_ops_argument() -> Value {
    json!([{"kind": "add", "note": {"startTick": 0, "pitch": 60, "durationTicks": 480}}])
}

/// 「没填」与「填了但为空数组」都要视为待补：只判断 key 是否存在会把 `ops:[]`
/// 当成已填，从而让 nextStep 携带一个原样重放必败的空数组。
fn ops_is_unfilled(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(Value::Array(items)) => items.is_empty(),
        _ => false,
    }
}

fn minimal_arguments(
    spec: &ToolSpec,
    arguments: Option<&Map<String, Value>>,
    domain: &Domain,
) -> Map<String, Value> {
    let mut template = Map::new();
    if let Some(arguments) = arguments {
        for (key, value) in arguments {
            if spec.param(key).is_some() {
                template.insert(key.clone(), value.clone());
            }
        }
    }
    for param in spec.required_params() {
        if !template.contains_key(param.name)
            && let Some(value) = placeholder(spec, param, domain)
        {
            template.insert(param.name.to_owned(), value);
        }
        // `placeholder` 返回 None（给不出可执行的值）时宁可不填；
        // 缺的必填键由 `next_step_for_template` 在 action 里说明。
    }
    if spec.name == "yeban_edit_notes" && ops_is_unfilled(template.get("ops")) {
        template.insert("ops".to_owned(), minimal_ops_argument());
    }
    template
}

/// 请求层修正模板里单个缺失/错类型参数的填充值。
///
/// 返回 `None` 表示**给不出可执行的值**：调用方不得填一个必败的值，模板里
/// 留空该键，并在 `nextStep.action` 里说明（见 `next_step_for_template`）。
/// 目前有两种 `None`：`yeban_set_macro` 的 `trackId` 且工程里没有带宏的轨；
/// `yeban_render_master` 的 `targetLufs`（区间内任一固定值都可能因内容不可达）。
fn placeholder(spec: &ToolSpec, param: &crate::tools::ParamSpec, domain: &Domain) -> Option<Value> {
    if let Some(values) = param.enum_values
        && let Some(first) = values().into_iter().next()
    {
        return Some(Value::from(first));
    }
    if let Some(project) = domain.active_project() {
        match param.name {
            "trackId" => {
                if spec.name == "yeban_set_macro" {
                    // `set_macro` 的前置条件是目标轨至少有一个宏；取第一条轨
                    // （旧行为）会在 filled 之外的工程上补到无宏轨，原样重放
                    // 报 INDEX_OUT_OF_BOUNDS。没有带宏的轨时返回 None（留空）。
                    return project
                        .tracks
                        .values()
                        .find(|track| !track.macros.is_empty())
                        .map(|track| Value::from(track.id.to_canonical_string()));
                }
                if let Some(track) = project.tracks.values().next() {
                    return Some(Value::from(track.id.to_canonical_string()));
                }
            }
            "clipId" => {
                if let Some(placement) = project
                    .tracks
                    .values()
                    .find_map(|track| track.clips.values().next())
                {
                    return Some(Value::from(placement.id.to_canonical_string()));
                }
            }
            "sceneId" => {
                if let Some(scene) = project.scenes.values().next() {
                    return Some(Value::from(scene.id.to_canonical_string()));
                }
            }
            _ => {}
        }
    }
    if param.name == "proposalId"
        && let Some(proposal) = domain.open_proposals().into_iter().next()
    {
        return Some(Value::from(proposal.id.to_canonical_string()));
    }
    // `yeban_open_project.seed` 是**创建内容对象**，不是随机种子。空对象 `{}`
    // 会被领域层的形状校验拒绝（`trackCount` 不在 0..=8、`notes` 不是数组），
    // 把它写进 nextStep 等于让调用方重试一次必败。这里给一个最小合法对象。
    if param.name == "seed" && param.json_type == "object" {
        return Some(json!({
            "trackCount": 1,
            "clipName": "Seed",
            "notes": [{"pitch": 60, "durationTicks": 480}]
        }));
    }
    // `targetLufs`：合法区间 [-70, 0]，但区间内任一固定值都可能因内容的
    // 实测响度/真峰值上限而不可达（-14.0 在 filled 样本上已实测够不着：
    // 实测 -18.73 LUFS，真峰值上限只放行到 -15.98 LUFS）；给不出一定可达
    // 的值时返回 None（留空），由 `next_step_for_template` 在 action 里说明。
    if spec.name == "yeban_render_master" && param.name == "targetLufs" {
        return None;
    }
    Some(range_aware_default(spec, param))
}

/// 有真实范围/格式的参数：模板填充值必须落在领域校验内（T-FIX-1102）。
///
/// 旧行为按 JSON 类型一律填 `0` / `"<replace>"`，不看范围：`bars: 0`（合法
/// 1..=`MAX_BARS`）、`limit: 0`（`limit` 必须 >= 1）原样重放必败；
/// `scale: "<replace>"` 不是合法音阶写法。`targetLufs` 不在这里填——见
/// `placeholder`：区间内任一固定值都可能因内容不可达，故留空并给文字指引。
/// 范围数字本身仍以领域层常量为准（`section_build::MAX_BARS`、
/// `view::MAX_LIMIT`），这里只定“填哪个合法值”，不另抄一份界。
/// 未列出的参数沿用旧的按类型缺省。
fn range_aware_default(spec: &ToolSpec, param: &crate::tools::ParamSpec) -> Value {
    match (spec.name, param.name) {
        // `bars` 合法 1..=64：填下界 1。
        ("yeban_propose_section", "bars") => Value::from(1),
        // `limit` 合法 1..=1000（超上界会被夹紧，下界 1 是硬拒绝）：填下界 1。
        ("yeban_query_project", "limit") => Value::from(1),
        // `scale` 须形如 "C minor"（领域层自己的示例写法）：填该示例。
        ("yeban_propose_section", "scale") => Value::from("C minor"),
        _ => match param.json_type {
            "boolean" => Value::Bool(false),
            "integer" | "number" => Value::from(0),
            "array" => json!([]),
            "object" => json!({}),
            _ => Value::from("<replace>"),
        },
    }
}

fn type_name(value: Option<&Value>) -> Value {
    Value::from(match value {
        None | Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    })
}

fn argument_at<'a>(call: &'a ToolCall, path: &str) -> Option<&'a Value> {
    let key = path
        .strip_prefix("arguments.")
        .unwrap_or(path)
        .rsplit('.')
        .next()
        .unwrap_or(path);
    call.arguments.get(key)
}

fn nearest<'a>(needle: &str, candidates: &'a [&str], limit: usize) -> Vec<&'a str> {
    let mut scored: Vec<(usize, &str)> = candidates
        .iter()
        .map(|candidate| (edit_distance(needle, candidate), *candidate))
        .filter(|(distance, _)| *distance <= 4)
        .collect();
    scored.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(right.1)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, candidate)| candidate)
        .collect()
}

fn edit_distance(left: &str, right: &str) -> usize {
    let left = left.chars().collect::<Vec<_>>();
    let right = right.chars().collect::<Vec<_>>();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for (i, left_char) in left.iter().enumerate() {
        let mut current = vec![i + 1];
        for (j, right_char) in right.iter().enumerate() {
            let substitution = previous[j] + usize::from(left_char != right_char);
            let insertion = current[j] + 1;
            let deletion = previous[j + 1] + 1;
            current.push(substitution.min(insertion).min(deletion));
        }
        previous = current;
    }
    previous[right.len()]
}

#[cfg(test)]
mod t1103_tests {
    use super::*;

    #[test]
    fn placeholder_tokens_are_detected_anywhere_in_a_string() {
        assert!(is_placeholder("<replace>"));
        assert!(is_placeholder("<project path>"));
        assert!(is_placeholder("/tmp/out/<replace>"));
        assert!(!is_placeholder("/tmp/normal/song.yeban"));
        assert!(!is_placeholder("hello world"));
        assert_eq!(
            placeholder_token("/tmp/out/<project path>").as_deref(),
            Some("<project path>")
        );
    }

    #[test]
    fn next_step_with_placeholders_is_marked_not_executable() {
        let next = mark_placeholders(serde_json::json!({
            "tool": "yeban_open_project",
            "arguments": {"path": "<project path>"},
            "action": "先打开目标工程再调用"
        }));
        assert_eq!(next["needsReplacement"], true);
        assert_eq!(next["placeholders"][0], "path");
        assert!(
            next["action"]
                .as_str()
                .unwrap_or_default()
                .contains("不要原样重放"),
            "action 必须警告不可原样重放: {next}"
        );
        let clean = mark_placeholders(serde_json::json!({
            "tool": "yeban_query_project",
            "arguments": {},
            "action": "先查"
        }));
        assert!(clean.get("needsReplacement").is_none());
    }
}
