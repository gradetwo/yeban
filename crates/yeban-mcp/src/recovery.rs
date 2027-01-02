//! MCP 失败信封的恢复字段（T-FIX-561）。

use serde_json::{Map, Value, json};

use crate::domain::Domain;
use crate::domain::notes::is_transport_like_kind;
use crate::jsonrpc::{ErrorObject, INVALID_PARAMS, TOOL_NOT_FOUND};
use crate::locale::{Locale, Msg};
use crate::tools::{ToolCall, ToolCallError, ToolSpec, tool, tool_names};

/// 候选清单上限。
pub const MAX_CANDIDATES: usize = 5;
/// 候选式 `accepted` 值清单上限。schema 的权威全集
pub const MAX_ACCEPTED: usize = 8;
/// `nextStep.arguments.ops` 回显上限（序列化字符数）：整批回显曾让
/// 512-op 批量错误响应膨胀到 136682 字符（T-FIX-2020349）；超限时换
/// 占位 ops 并披露省略条数，坏 op 位置由 `error.data` 的
/// `opIndex`/`errors[]` 点名。
const MAX_NEXT_STEP_OPS_CHARS: usize = 4096;

/// `tools/call` 的请求层失败 → 带恢复字段的 JSON-RPC 错误。
#[must_use]
pub fn tool_call_error(
    error: &ToolCallError,
    params: Option<&Value>,
    domain: &Domain,
) -> ErrorObject {
    let (code, message) = match error {
        ToolCallError::UnknownTool { name } => {
            let short = truncate_echo(name, MAX_ECHO_CHARS);
            (TOOL_NOT_FOUND, format!("unknown tool `{short}`"))
        }
        other => (INVALID_PARAMS, other.to_string()),
    };
    let locale = domain.locale();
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
                next_step_for_template(spec, tool_name.unwrap_or(""), template, None, locale),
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
                next_step_for_template(spec, tool_name.unwrap_or(""), template, None, locale),
            );
        }
        ToolCallError::UnknownTool { name } => {
            reason(&mut data, "unknownTool");
            location(&mut data, "params.name");
            let echoed = truncate_echo(name, MAX_ECHO_CHARS);
            data.insert("received".to_owned(), Value::from(echoed.as_ref()));
            // Check explicit natural-synonym table before Levenshtein so e.g. `yeban_remove_track`
            // never misdirects to `yeban_move_track`.
            if let Some((canonical, args, action)) = natural_tool_synonym(name, locale) {
                data.insert("candidates".to_owned(), json!([canonical]));
                data.insert(
                    "expected".to_owned(),
                    Value::from(locale.render(Msg::ExpectedRegisteredTool, &[])),
                );
                data.insert(
                    "nextStep".to_owned(),
                    mark_placeholders(
                        json!({
                            "action": action,
                            "tool": canonical,
                            "arguments": args,
                            "needsReplacement": true
                        }),
                        locale,
                    ),
                );
            } else {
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
                    Value::from(locale.render(Msg::ExpectedRegisteredTool, &[])),
                );
                data.insert(
                    "nextStep".to_owned(),
                    candidates
                        .first()
                        .filter(|candidate| edit_distance(name, candidate) <= 2)
                        .map_or_else(list_tools_next_step, |candidate| {
                            json!({
                                "action": locale.render(Msg::NextStepRetryNearestTool, &[]),
                                "tool": candidate,
                                "arguments": {},
                                "needsReplacement": true
                            })
                        }),
                );
            }
        }
        ToolCallError::MissingParam { name } => {
            reason(&mut data, "missingParam");
            location(&mut data, format!("arguments.{name}"));
            data.insert(
                "expected".to_owned(),
                Value::from(expected_type(spec, name, locale)),
            );
            let template =
                spec.map_or_else(Map::new, |spec| minimal_arguments(spec, arguments, domain));
            let dropped = (!template.contains_key(name)).then_some(name.as_str());
            data.insert(
                "nextStep".to_owned(),
                next_step_for_template(spec, tool_name.unwrap_or(""), template, dropped, locale),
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
            // ISS-MYB1MGXJ-E1BCDB: an illegal `startTick`/`endTick` type
            // must not be "corrected" to the integer default 0 — as an
            // `endTick` that template is doomed (`startTick >= 0`), and
            // as a `startTick` it silently re-scopes the export to
            // `[0, endTick)`. Keep the original value and demand an
            // explicit replacement instead.
            let tick_range_field = matches!(name.as_str(), "startTick" | "endTick");
            let mut template = spec.map_or_else(Map::new, |spec| {
                if tick_range_field {
                    minimal_arguments(spec, arguments, domain)
                } else {
                    corrected_argument(spec, arguments, name, domain)
                }
            });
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
            let next_step = if tick_range_field {
                json!({
                    "tool": tool_name.unwrap_or(""),
                    "arguments": Value::Object(template),
                    "needsReplacement": true,
                    "action": format!(
                        "`{name}` 必须是 ≥ 0 的整数 tick 且保证 `startTick < endTick`：\
                         模板保留原值并标 needsReplacement，换成合法整数后重试；\
                         不要原样重放，模板不会替你把 `endTick` 填成 0"
                    ),
                })
            } else {
                next_step_for_template(spec, tool_name.unwrap_or(""), template, dropped, locale)
            };
            data.insert("nextStep".to_owned(), next_step);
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
        ToolCallError::BlankParam { name } => {
            reason(&mut data, "parameterMustBeNonEmpty");
            location(&mut data, format!("arguments.{name}"));
            data.insert(
                "expected".to_owned(),
                Value::from(locale.render(Msg::ExpectedNonBlankString, &[])),
            );
            data.insert(
                "hint".to_owned(),
                Value::from(format!(
                    "`{name}` 不得为空或纯空白：给一个含非空白字符的键，或省略该参数"
                )),
            );
            let mut template =
                spec.map_or_else(Map::new, |spec| minimal_arguments(spec, arguments, domain));
            template.remove(name);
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
                        .map(|value| Value::from(value.as_str()))
                        .collect(),
                ),
            );
            let candidates = if tool_name == Some("yeban_propose_section") && name == "seed" {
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
                Value::from(locale.render(Msg::ExpectedAcceptedArgumentName, &[])),
            );
            let template = spec.map_or_else(Map::new, |spec| {
                minimal_arguments_without(spec, arguments, name, domain)
            });
            let mut next =
                next_step_for_template(spec, tool_name.unwrap_or(""), template, None, locale);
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
    let error = some_or_return!(value.get_mut("error").and_then(Value::as_object_mut), value);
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
    let data = some_or_return!(data_value.as_object_mut(), value);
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
    let default_retryable = data.contains_key("retryAfterMs")
        || code == "DISK_FULL"
        || data.get("reason").and_then(Value::as_str) == Some("diskFull");
    data.entry("retryable".to_owned())
        .or_insert(Value::Bool(default_retryable));
    if data.get("reason").and_then(Value::as_str) == Some("createAndSample")
        && !data.contains_key("field")
    {
        location(data, "sample");
    }

    // ISS-MXWBRW80-35A771：一些工具把参数**值**（如相对路径）放进 data.path；若它
    // 原样落成 data.field，nextStep「按 field 修正」就成了无效建议。对照本次实参
    // 找出该值实际属于哪个参数名，并把 received 回填为该参数值。
    if !data.contains_key("field")
        && let Some(value) = data.get("path").and_then(Value::as_str).map(str::to_owned)
    {
        if let Some(field) = parameter_path_for_value(call, &value) {
            data.insert("field".to_owned(), Value::from(field));
            data.entry("received".to_owned())
                .or_insert_with(|| Value::from(value));
        } else if (is_filesystem_path(&value) || value.contains('/') || value.contains('\\'))
            && call.tool.param("path").is_some()
        {
            data.insert("field".to_owned(), Value::from("path"));
            data.entry("received".to_owned())
                .or_insert_with(|| Value::from(value));
        }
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
            (data.get("reason").and_then(Value::as_str) == Some("clipPlacementNotFound"))
                .then(|| data.get("placementId").cloned())
                .flatten()
        })
        .or_else(|| {
            path.as_deref()
                .and_then(|path| argument_at(call, path))
                .cloned()
        })
        .unwrap_or(Value::Null);
    data.entry("received".to_owned()).or_insert(received);
    if let Some(expected) = expected_for(&code, data, call, path.as_deref(), domain.locale()) {
        data.insert("expected".to_owned(), expected);
    }

    let (accepted_all, accepted_key) = accepted_source_values(data, call, path.as_deref());
    let accepted: Vec<Value> = if accepted_key == Some("supportedFormats") {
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
    let mut candidates = entity_candidates(&code, data, domain);
    if !candidates.is_empty() && !data.contains_key("candidates") {
        let needle = data
            .get("trackName")
            .or_else(|| data.get("clipName"))
            .or_else(|| data.get("name"))
            .or_else(|| data.get("placementId"))
            .or_else(|| data.get("trackId"))
            .or_else(|| data.get("clipId"))
            .or_else(|| data.get("entityId"))
            .and_then(Value::as_str);
        if let Some(needle) = needle {
            let needle_lower = needle.to_ascii_lowercase();
            candidates.sort_by_key(|item| {
                let label = item
                    .get("name")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                (edit_distance(&needle_lower, &label), label)
            });
        }
        let total = candidates.len();
        let truncated = total > MAX_CANDIDATES;
        data.insert(
            "candidates".to_owned(),
            Value::Array(candidates.into_iter().take(MAX_CANDIDATES).collect()),
        );
        if truncated {
            data.insert("totalCandidates".to_owned(), Value::from(total));
            data.insert("truncated".to_owned(), Value::Bool(true));
        }
    }
    if !data.contains_key("nextStep") {
        data.insert(
            "nextStep".to_owned(),
            next_step_for_domain(call, &code, data, path.as_deref(), &accepted, domain),
        );
    }
    // ISS-MYAQNLKO-E17155: an idempotencyKey conflict nextStep was an
    // action-only shell (no tool/arguments), so it could not be
    // followed literally. Fill in this call's tool and arguments with
    // the conflicting key removed: replaying that template executes
    // the requested operation as a new call; a caller that still
    // wants idempotency protection adds a fresh key first.
    if data.get("reason").and_then(Value::as_str) == Some("idempotencyKeyConflict")
        && let Some(next) = data.get_mut("nextStep").and_then(Value::as_object_mut)
        && (!next.contains_key("tool") || !next.contains_key("arguments"))
    {
        next.entry("tool".to_owned())
            .or_insert_with(|| Value::from(call.tool.name));
        if !next.contains_key("arguments") {
            let mut arguments = call.arguments.clone();
            arguments.remove(crate::tools::IDEMPOTENCY_KEY_PARAM);
            next.insert("arguments".to_owned(), Value::Object(arguments));
        }
        let action = next
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !action.contains("nextStep.arguments") {
            next.insert(
                "action".to_owned(),
                Value::from(format!(
                    "{action}（nextStep.arguments 已去掉冲突的旧 idempotencyKey，可原样执行；需要幂等保护时先换一个新的 idempotencyKey）"
                )),
            );
        }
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
pub fn normalize_error_data(data: &mut Map<String, Value>) {
    // T-FIX-2020349: `received` must not echo a whole batch back (an
    // aggregated ops error set field="ops", so received became all 512
    // ops). Replace oversized values with a disclosed summary.
    if let Some(received) = data.get("received") {
        let serialized_len = received.to_string().len();
        if serialized_len > MAX_NEXT_STEP_OPS_CHARS {
            let summary = match received {
                Value::Array(items) => json!({
                    "truncated": true,
                    "itemCount": items.len(),
                    "receivedChars": serialized_len,
                }),
                Value::Object(map) => json!({
                    "truncated": true,
                    "keyCount": map.len(),
                    "receivedChars": serialized_len,
                }),
                Value::String(text) => json!({
                    "truncated": true,
                    "receivedChars": text.chars().count(),
                }),
                _ => json!({ "truncated": true, "receivedChars": serialized_len }),
            };
            data.insert("received".to_owned(), summary);
            data.insert("receivedTruncated".to_owned(), Value::Bool(true));
        }
    }
    if let Some(Value::Array(items)) = data.get_mut("candidates") {
        for item in items.iter_mut() {
            if let Some(name) = item.as_str() {
                let id = name.to_owned();
                *item = json!({"id": id, "name": name});
            }
        }
    }
    if let Some(next) = data.get_mut("nextStep").and_then(Value::as_object_mut) {
        if !next.contains_key("action") {
            next.insert(
                "action".to_owned(),
                Value::from("按 error.data 的 reason/field/received/expected 修正后重试"),
            );
        }
        // T-FIX-2020349/2020350/2020344: never echo a whole large batch
        // back in nextStep (`ops`, or any other oversized argument such
        // as a 745-entry `trackOrder`). Replace with a placeholder /
        // disclosed summary and say how much was omitted; the bound is
        // on serialized size alone, not item count.
        let (ops_omitted, oversized) =
            match next.get_mut("arguments").and_then(Value::as_object_mut) {
                Some(args) => {
                    args.remove(crate::tools::IDEMPOTENCY_KEY_PARAM);
                    let ops_omitted = args.get("ops").and_then(Value::as_array).and_then(|ops| {
                        (ops.iter().map(|op| op.to_string().len()).sum::<usize>()
                            > MAX_NEXT_STEP_OPS_CHARS)
                            .then_some(ops.len())
                    });
                    if ops_omitted.is_some() {
                        args.insert("ops".to_owned(), placeholder_ops_argument());
                    }
                    let oversized: Vec<(String, usize, usize)> = args
                        .iter()
                        .filter(|(key, _)| key.as_str() != "ops")
                        .filter_map(|(key, value)| {
                            let chars = value.to_string().len();
                            (chars > MAX_NEXT_STEP_OPS_CHARS).then(|| {
                                let items = value.as_array().map_or(0, Vec::len);
                                (key.clone(), items, chars)
                            })
                        })
                        .collect();
                    for (key, items, chars) in &oversized {
                        args.insert(
                            key.clone(),
                            json!({
                                "truncated": true,
                                "itemCount": items,
                                "receivedChars": chars,
                            }),
                        );
                    }
                    (ops_omitted, oversized)
                }
                None => (None, Vec::new()),
            };
        if let Some(omitted) = ops_omitted {
            next.insert("needsReplacement".to_owned(), Value::Bool(true));
            next.insert("opsOmitted".to_owned(), Value::from(omitted));
            if let Some(action) = next.get("action").and_then(Value::as_str) {
                let action = format!(
                    "{action}（nextStep 未回显整批 {omitted} 条 ops；按 error.data 的 opIndex/errors[] 修正原批后重试，禁止原样重放占位 ops）"
                );
                next.insert("action".to_owned(), Value::from(action));
            }
        }
        for (key, items, _) in &oversized {
            next.insert("needsReplacement".to_owned(), Value::Bool(true));
            next.insert(format!("{key}Omitted"), Value::from(*items));
            if let Some(action) = next.get("action").and_then(Value::as_str) {
                let action = format!(
                    "{action}（nextStep 未回显整份 {key}（{items} 项）；按 error.data 的 field/reason 修正原参数后重试，禁止原样重放占位值）"
                );
                next.insert("action".to_owned(), Value::from(action));
            }
        }
    }
    match (data.get("field").cloned(), data.get("path").cloned()) {
        (Some(field), None) => {
            data.insert("path".to_owned(), field);
        }
        (None, Some(path)) if !path.as_str().is_some_and(is_filesystem_path) => {
            data.insert("field".to_owned(), path);
        }
        _ => {}
    }
}

/// 在本次调用的实参里找一个等于 `value` 的字符串值，返回它的参数路径（如 `path`、
/// `ops[0].trackId`）。用于把 `error.data.path` 里装着的参数值还原成参数名。
fn parameter_path_for_value(call: &ToolCall, value: &str) -> Option<String> {
    fn walk(prefix: &str, current: &Value, needle: &str) -> Option<String> {
        match current {
            Value::String(text) if text == needle => Some(prefix.to_owned()),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .find_map(|(index, item)| walk(&format!("{prefix}[{index}]"), item, needle)),
            Value::Object(map) => map
                .iter()
                .find_map(|(key, item)| walk(&format!("{prefix}.{key}"), item, needle)),
            _ => None,
        }
    }
    let root = Value::Object(call.arguments.clone());
    walk("arguments", &root, value).map(|path| path.trim_start_matches("arguments.").to_owned())
}

/// 区分文件系统路径（如 `/tmp/a.wav`、`C:\a.wav`、`./out`）与参数路径（如 `ops[0].pitch`）。
fn is_filesystem_path(s: &str) -> bool {
    s.starts_with('/')
        || s.starts_with("~/")
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with("file://")
        || s.contains('\\')
        || (s.len() >= 3
            && s.as_bytes()[0].is_ascii_alphabetic()
            && s.as_bytes()[1] == b':'
            && matches!(s.as_bytes()[2], b'/' | b'\\'))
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
    if let Some(field) = data.get("field").and_then(Value::as_str) {
        return Some(field.to_owned());
    }
    if let Some(path) = data
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| !is_filesystem_path(s))
    {
        return Some(path.to_owned());
    }
    let reason = data.get("reason").and_then(Value::as_str).unwrap_or("");
    match code {
        "TRACK_NOT_FOUND" => Some("trackId".to_owned()),
        // T-FIX-2021008: a missing placement blames the placement
        // identity, not the material clip id the hint warns against.
        "CLIP_NOT_FOUND" if reason == "clipPlacementNotFound" => Some("placementId".to_owned()),
        "CLIP_NOT_FOUND" => Some("clipId".to_owned()),
        "PROPOSAL_NOT_FOUND" => Some("proposalId".to_owned()),
        "ENTITY_NOT_FOUND" => match reason {
            "trackNotFound" => Some("trackId".to_owned()),
            "clipNotFound" => Some("clipId".to_owned()),
            "sceneNotFound" => Some("sceneId".to_owned()),
            "sectionNotFound" => Some("sectionId".to_owned()),
            _ => None,
        },
        "STYLE_NOT_FOUND" => {
            if data.contains_key("style") {
                Some("style".to_owned())
            } else {
                Some("stylePreset".to_owned())
            }
        }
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

fn expected_type(spec: Option<&ToolSpec>, name: &str, locale: Locale) -> String {
    spec.and_then(|spec| spec.param(name)).map_or_else(
        || locale.render(Msg::ExpectedDeclaredType, &[]),
        |param| param.json_type.to_owned(),
    )
}

fn expected_for(
    code: &str,
    data: &Map<String, Value>,
    call: &ToolCall,
    path: Option<&str>,
    locale: Locale,
) -> Option<Value> {
    if let Some(expected) = data.get("expected") {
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
        "TRACK_NOT_FOUND" | "CLIP_NOT_FOUND" | "PROPOSAL_NOT_FOUND" | "ENTITY_NOT_FOUND" => Some(
            Value::from(locale.render(Msg::ExpectedExistingEntityId, &[])),
        ),
        "STYLE_NOT_FOUND" => Some(Value::from(locale.render(Msg::ExpectedStylePreset, &[]))),
        "NO_ACTIVE_PROJECT" => Some(Value::from(locale.render(Msg::ExpectedOpenedProject, &[]))),
        "OUT_OF_RANGE" => {
            let min = data.get("min").filter(|v| !v.is_null()).cloned();
            let max = data.get("max").filter(|v| !v.is_null()).cloned();
            match (min, max) {
                (Some(min), Some(max)) => Some(json!({"min": min, "max": max})),
                (Some(min), None) => Some(json!({"min": min})),
                (None, Some(max)) => Some(json!({"max": max})),
                (None, None) => Some(Value::from(locale.render(Msg::ExpectedWithinRange, &[]))),
            }
        }
        "INVALID_PARAMETER_RANGE" => {
            let accepted = accepted_values(data, call, path);
            if accepted.is_empty() {
                Some(Value::from(locale.render(Msg::ExpectedSchemaValue, &[])))
            } else {
                Some(json!({"oneOf": accepted}))
            }
        }
        _ => None,
    }
}

fn accepted_values(data: &Map<String, Value>, call: &ToolCall, path: Option<&str>) -> Vec<Value> {
    let (values, key) = accepted_source_values(data, call, path);
    if key == Some("supportedFormats") {
        return values;
    }
    values.into_iter().take(MAX_ACCEPTED).collect()
}

/// 完整候选来源：优先用错误载荷里已有的清单，其次用工具 schema 的 enum。
fn accepted_source_values(
    data: &Map<String, Value>,
    call: &ToolCall,
    path: Option<&str>,
) -> (Vec<Value>, Option<&'static str>) {
    for key in ["supportedFormats", "supportedKinds"] {
        if let Some(array) = data.get(key).and_then(Value::as_array) {
            return (array.clone(), Some(key));
        }
    }
    for key in [
        "accepted",
        "allowed",
        "availablePresets",
        "availableStyles",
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
    let path = some_or_return!(path, (Vec::new(), None));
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

/// 在 `ops` 中定位未知 `kind`：优先用错误载荷自带的 `received`/`opIndex`
/// （此时 `supportedKinds` 可能只是截断示例，不能拿来做全集判定）。
fn unknown_ops_kind(call: &ToolCall, data: &Map<String, Value>) -> Option<(usize, String)> {
    if let Some(kind) = data.get("received").and_then(Value::as_str) {
        let index = data
            .get("opIndex")
            .and_then(Value::as_u64)
            .and_then(|raw| usize::try_from(raw).ok())
            .unwrap_or(0);
        return Some((index, kind.to_owned()));
    }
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
    let project = some_or_return!(domain.active_project(), Vec::new());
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
        // T-FIX-2021008: placement candidates are placement identities
        // (scoped to the named track when one is given), never material
        // clip-pool ids a retry would reject again.
        "CLIP_NOT_FOUND"
            if data.get("reason").and_then(Value::as_str) == Some("clipPlacementNotFound") =>
        {
            let named_track = data.get("trackId").and_then(Value::as_str);
            project
                .tracks
                .values()
                .filter(|track| named_track.is_none_or(|id| track.id.to_canonical_string() == id))
                .flat_map(|track| {
                    track.clips.values().map(move |placement| {
                        let clip_name = project
                            .clip_pool
                            .get(&placement.clip_id)
                            .map(|entry| entry.name.clone())
                            .unwrap_or_default();
                        json!({
                            "id": placement.id.to_canonical_string(),
                            "name": clip_name,
                            "placementId": placement.id.to_canonical_string(),
                            "trackId": track.id.to_canonical_string(),
                            "trackName": track.name,
                            "clipId": placement.clip_id.to_canonical_string(),
                            "clipName": clip_name,
                        })
                    })
                })
                .collect()
        }
        "CLIP_NOT_FOUND" => project
            .clip_pool
            .values()
            .map(|entry| {
                json!({
                    "id": entry.id.to_canonical_string(),
                    "name": entry.name,
                })
            })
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

/// 从 detail 的 `min..=max` 或 `[min, max]` 片段解析数值区间（支持负号与小数）。
fn range_from_detail(detail: &str) -> Option<(f64, f64)> {
    if let Some(pos) = detail.find("..=") {
        let before = &detail[..pos];
        let after = &detail[pos + 3..];
        let left: String = before
            .chars()
            .rev()
            .take_while(|ch| ch.is_ascii_digit() || *ch == '.' || *ch == '-')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let right: String = after
            .chars()
            .take_while(|ch| ch.is_ascii_digit() || *ch == '.' || *ch == '-')
            .collect();
        if let (Ok(min), Ok(max)) = (left.parse::<f64>(), right.parse::<f64>())
            && min <= max
        {
            return Some((min, max));
        }
    }
    if let Some(open) = detail.find('[')
        && let Some(rel_close) = detail[open + 1..].find(']')
    {
        let inner = &detail[open + 1..open + 1 + rel_close];
        if let Some((a, b)) = inner.split_once(',') {
            let left = a.trim().trim_start_matches('+');
            let right = b.trim().trim_start_matches('+');
            if let (Ok(min), Ok(max)) = (left.parse::<f64>(), right.parse::<f64>())
                && min <= max
            {
                return Some((min, max));
            }
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ArgumentPathStep {
    Key(String),
    Index(usize),
}

fn parse_argument_path(field: &str) -> Option<Vec<ArgumentPathStep>> {
    let field = field.strip_prefix("arguments.").unwrap_or(field);
    if field.is_empty() {
        return None;
    }
    let mut steps = Vec::new();
    for segment in field.split('.') {
        let mut rest = segment;
        let name_len = rest.find('[').unwrap_or(rest.len());
        let name = &rest[..name_len];
        if !name.is_empty() {
            steps.push(ArgumentPathStep::Key(name.to_owned()));
        }
        rest = &rest[name_len..];
        while let Some(after) = rest.strip_prefix('[') {
            let end = after.find(']')?;
            let index: usize = after[..end].parse().ok()?;
            steps.push(ArgumentPathStep::Index(index));
            rest = &after[end + 1..];
        }
        if !rest.is_empty() {
            return None;
        }
    }
    (!steps.is_empty()).then_some(steps)
}

fn argument_path_get<'a>(root: &'a Value, steps: &[ArgumentPathStep]) -> Option<&'a Value> {
    let mut current = root;
    for step in steps {
        current = match step {
            ArgumentPathStep::Key(key) => current.as_object()?.get(key)?,
            ArgumentPathStep::Index(index) => current.as_array()?.get(*index)?,
        };
    }
    Some(current)
}

fn argument_path_set(root: &mut Value, steps: &[ArgumentPathStep], value: Value) -> bool {
    let Some((last, parents)) = steps.split_last() else {
        return false;
    };
    let mut current = root;
    for step in parents {
        let Some(next) = (match step {
            ArgumentPathStep::Key(key) => current.as_object_mut().and_then(|map| map.get_mut(key)),
            ArgumentPathStep::Index(index) => current
                .as_array_mut()
                .and_then(|items| items.get_mut(*index)),
        }) else {
            return false;
        };
        current = next;
    }
    match (last, current) {
        (ArgumentPathStep::Key(key), Value::Object(map)) => {
            if !map.contains_key(key) {
                return false;
            }
            map.insert(key.clone(), value);
            true
        }
        (ArgumentPathStep::Index(index), Value::Array(items)) => {
            let Some(slot) = items.get_mut(*index) else {
                return false;
            };
            *slot = value;
            true
        }
        _ => false,
    }
}

fn argument_path_remove(root: &mut Value, steps: &[ArgumentPathStep]) -> bool {
    let Some((last, parents)) = steps.split_last() else {
        return false;
    };
    let mut current = root;
    for step in parents {
        let Some(next) = (match step {
            ArgumentPathStep::Key(key) => current.as_object_mut().and_then(|map| map.get_mut(key)),
            ArgumentPathStep::Index(index) => current
                .as_array_mut()
                .and_then(|items| items.get_mut(*index)),
        }) else {
            return false;
        };
        current = next;
    }
    match (last, current) {
        (ArgumentPathStep::Key(key), Value::Object(map)) => map.remove(key).is_some(),
        (ArgumentPathStep::Index(index), Value::Array(items)) if *index < items.len() => {
            items.remove(*index);
            true
        }
        _ => false,
    }
}

fn find_argument_key_paths(value: &Value, key: &str, prefix: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (child_key, child) in map {
                let path = if prefix.is_empty() {
                    child_key.clone()
                } else {
                    format!("{prefix}.{child_key}")
                };
                if child_key == key {
                    out.push(path.clone());
                }
                find_argument_key_paths(child, key, &path, out);
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                find_argument_key_paths(child, key, &format!("{prefix}[{index}]"), out);
            }
        }
        _ => {}
    }
}

/// 解析错误 `field` 在模板里的实际路径：先按显式路径找，找不到时
/// 递归定位嵌套同名字段（例如 `setTransportConfig` 的 `metronomeVolume`
/// 实际位于 `ops[0].metronomeVolume`）。
fn resolve_argument_field_path(template: &Map<String, Value>, field: &str) -> Option<String> {
    let normalized = field.strip_prefix("arguments.").unwrap_or(field);
    let root = Value::Object(template.clone());
    if let Some(steps) = parse_argument_path(normalized)
        && argument_path_get(&root, &steps).is_some()
    {
        return Some(normalized.to_owned());
    }
    let leaf = normalized
        .split(['.', '['])
        .rfind(|part| !part.is_empty())
        .unwrap_or(normalized)
        .trim_end_matches(']');
    let mut found = Vec::new();
    find_argument_key_paths(&root, leaf, "", &mut found);
    // Avoid silently corrupting ops[0]/notes[0] when the same leaf appears in multiple elements.
    if found.len() == 1 {
        found.into_iter().next()
    } else {
        None
    }
}

/// 批量 `ops` 报错带 `opIndex` 时，把 op 内相对字段（如 `scene.tempo`）
/// 精确定位到 `ops[i].scene.tempo`，避免同批多个 op 都有同名叶键时
/// `resolve_argument_field_path` 因 found.len()!=1 而放弃定位。
fn resolve_op_argument_field_path(
    template: &Map<String, Value>,
    data: &Map<String, Value>,
    field: &str,
) -> Option<String> {
    let normalized = field.strip_prefix("arguments.").unwrap_or(field);
    if let Some(index) = data.get("opIndex").and_then(Value::as_u64) {
        let candidate = format!("ops[{index}].{normalized}");
        if let Some(steps) = parse_argument_path(&candidate) {
            let root = Value::Object(template.clone());
            if argument_path_get(&root, &steps).is_some() {
                return Some(candidate);
            }
        }
        // ISS-MYAQNLKO-E17155: batch errors name the bare leaf
        // (`pitch`, `noteId`) while the value lives deeper in the op
        // (`ops[1].note.pitch`) and sibling ops carry the same leaf,
        // so the global unique-leaf search gives up and the illegal
        // value was echoed back uncorrected. Search only the blamed
        // op's subtree; a unique hit is the exact correction site.
        if let Some(op) = template
            .get("ops")
            .and_then(Value::as_array)
            .and_then(|ops| usize::try_from(index).ok().and_then(|i| ops.get(i)))
        {
            let leaf = normalized
                .split(['.', '['])
                .rfind(|part| !part.is_empty())
                .unwrap_or(normalized)
                .trim_end_matches(']');
            let mut found = Vec::new();
            find_argument_key_paths(op, leaf, &format!("ops[{index}]"), &mut found);
            if found.len() == 1 {
                return found.into_iter().next();
            }
        }
    }
    resolve_argument_field_path(template, field)
}

fn set_argument_field(template: &mut Map<String, Value>, field: &str, value: Value) -> bool {
    let resolved = resolve_argument_field_path(template, field)
        .unwrap_or_else(|| field.strip_prefix("arguments.").unwrap_or(field).to_owned());
    let Some(steps) = parse_argument_path(&resolved) else {
        return false;
    };
    let mut root = Value::Object(std::mem::take(template));
    let updated = argument_path_set(&mut root, &steps, value);
    if let Value::Object(map) = root {
        *template = map;
    }
    updated
}

fn remove_argument_field(template: &mut Map<String, Value>, field: &str) -> bool {
    let resolved = resolve_argument_field_path(template, field)
        .unwrap_or_else(|| field.strip_prefix("arguments.").unwrap_or(field).to_owned());
    let Some(steps) = parse_argument_path(&resolved) else {
        return false;
    };
    let mut root = Value::Object(std::mem::take(template));
    let updated = argument_path_remove(&mut root, &steps);
    if let Value::Object(map) = root {
        *template = map;
    }
    updated
}

fn argument_field_f64(template: &Map<String, Value>, field: &str) -> Option<f64> {
    let resolved = resolve_argument_field_path(template, field)?;
    let steps = parse_argument_path(&resolved)?;
    let root = Value::Object(template.clone());
    argument_path_get(&root, &steps)?.as_f64()
}

fn argument_field_value(template: &Map<String, Value>, field: &str) -> Option<Value> {
    let resolved = resolve_argument_field_path(template, field)?;
    let steps = parse_argument_path(&resolved)?;
    let root = Value::Object(template.clone());
    argument_path_get(&root, &steps).cloned()
}

/// 数值越界钳位值：按字段现值的类型生成可执行修正值。
///
/// ISS-MY9ZFW1Y-BDCE99：`transform:"tape:4.001"` 是字符串规格，
/// 旧实现取不到 f64 便以 min 为当前值、把 JSON 数字 0.25 写回
/// 字符串字段——类型错且上越界夹到下界，照模板重试必二次失败。
/// 现值是 `prefix:number` 字符串时解析数值、夹到最近合法边界、
/// 写回字符串规格；不可解析字符串返回 `None`（不伪造数字，
/// 落入既有 placeholder/移除逻辑）；数字现值维持原钳位口径。
fn clamped_argument_value(
    template: &Map<String, Value>,
    field: &str,
    min: Option<f64>,
    max: Option<f64>,
) -> Option<Value> {
    if min.is_none() && max.is_none() {
        return None;
    }
    let clamp_number = |current: f64| -> f64 {
        if !current.is_finite() {
            return current;
        }
        current.clamp(min.unwrap_or(f64::MIN), max.unwrap_or(f64::MAX))
    };
    let integral_bounds =
        min.is_none_or(|v| v.fract() == 0.0) && max.is_none_or(|v| v.fract() == 0.0);
    let number_value = |raw: f64| -> Value {
        let fixed = clamp_number(raw);
        if integral_bounds && fixed.fract() == 0.0 {
            json!(fixed as i64)
        } else {
            json!(fixed)
        }
    };
    match argument_field_value(template, field) {
        Some(Value::String(text)) if text.contains(':') => {
            let (prefix, number) = text.rsplit_once(':')?;
            if prefix.is_empty() {
                return None;
            }
            let current: f64 = number.trim().parse().ok()?;
            if !current.is_finite() {
                return None;
            }
            let fixed = clamp_number(current);
            let rendered = if fixed.fract() == 0.0 {
                format!("{}", fixed as i64)
            } else {
                format!("{fixed}")
            };
            Some(Value::String(format!("{prefix}:{rendered}")))
        }
        // 弯音曲线等 [[tick, cents], ...] 数组：保留点与 tick，只把 cents 钳到合法域；
        // 不能把整条曲线退化成标量或当作 optional 字段删掉（ISS-MY9Q5DEW-55A248）。
        Some(Value::Array(items))
            if !items.is_empty()
                && items.iter().all(|pair| {
                    pair.as_array().is_some_and(|values| {
                        values.len() == 2
                            && values[0].is_number()
                            && values[1].as_f64().is_some_and(f64::is_finite)
                    })
                }) =>
        {
            let mut fixed = Vec::with_capacity(items.len());
            for pair in items {
                let values = pair.as_array()?;
                let cents = values[1].as_f64()?;
                fixed.push(json!([values[0].clone(), number_value(cents)]));
            }
            Some(Value::Array(fixed))
        }
        Some(Value::Number(_)) => {
            let current = argument_field_f64(template, field)?;
            Some(number_value(current))
        }
        // T-FIX-2021068: a non-number scalar `value` is a type
        // error, not an out-of-range number: guessing the bound
        // here made nextStep replayable into an unrequested write
        // (automation point.value "NaN" became -60) or still out
        // of range (cutoff_hz became 0). Fall through to the
        // placeholder guidance for `value`; other fields keep the
        // established bound-fill repair (e.g. loopIterations).
        Some(_) | None
            if field
                .rsplit(['.', '['])
                .next()
                .is_some_and(|leaf| leaf.trim_end_matches(']') == "value") =>
        {
            None
        }
        Some(Value::String(_)) | None => {
            let current =
                argument_field_f64(template, field).unwrap_or_else(|| min.or(max).unwrap_or(0.0));
            Some(number_value(current))
        }
        Some(_) => None,
    }
}

/// T-FIX-2021103: a rejected tempo / time-signature map-point `tick`
/// (schema `minimum: 1`). Tick 0 reports `tempoMapZeroTick`; negative,
/// fractional, string and null ticks report
/// `valueMustBeUnsignedInteger` with `expected: "≥ 1"`. Either way 0 is
/// not a legal correction, and guessing tick 1 would write a map point
/// the caller never asked for, so recovery keeps the original value
/// and demands an explicit replacement (the T-FIX-2021068 scalar rule).
fn map_point_tick_rejection(data: &Map<String, Value>) -> bool {
    match data.get("reason").and_then(Value::as_str) {
        Some("tempoMapZeroTick") => true,
        Some("valueMustBeUnsignedInteger") => {
            data.get("field").and_then(Value::as_str) == Some("tick")
                && data.get("expected").and_then(Value::as_str) == Some("≥ 1")
        }
        _ => false,
    }
}

/// 净化 `nextStep.arguments`：绝不把刚被拒的坏值原样回带。
fn sanitize_next_step_arguments(
    call: &ToolCall,
    data: &Map<String, Value>,
    template: &mut Map<String, Value>,
    locale: Locale,
) -> Option<String> {
    let reason = data.get("reason").and_then(Value::as_str).unwrap_or("");
    let detail = data.get("detail").and_then(Value::as_str).unwrap_or("");
    match reason {
        "createAndSample" => {
            template.remove("sample");
            Some("已移除与 create:true 冲突的 sample；按本模板新建空工程重试".to_owned())
        }
        other if other != "createRequiresAddOps" => {
            let field = data
                .get("field")
                .and_then(Value::as_str)
                .or_else(|| first_backticked(detail));
            if let Some(field) = field {
                // ISS-MYAR0XQG-04B791 / ISS-MYAQNLKO-E17155: some
                // rejected fields have no safe guessed correction.
                // A setParam lane names *which parameter* the value
                // writes, so substituting the first allowed lane
                // (TrackVolume) silently retargets the write; an
                // illegal ULID identifies a required entity, so
                // dropping it (or inventing one) breaks or retargets
                // the op. Keep the field in place as a marked
                // placeholder (`mark_placeholders` flags
                // needsReplacement) and name the correct surface.
                if matches!(
                    reason,
                    "unknownStaticLane" | "staticLaneNotApplicable" | "invalidUlid"
                ) {
                    let received = data
                        .get("received")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if let Some(resolved) = resolve_op_argument_field_path(template, data, field)
                        && set_argument_field(template, &resolved, json!("<replace>"))
                    {
                        return Some(match (reason, received) {
                            ("staticLaneNotApplicable", "SendGain") => format!(
                                "`setParam` 不接受 `SendGain`：发送增益走 `setRoutingGain` op（需 `edgeId`/`gainDb`）。模板把 `{resolved}` 换成占位符并标 needsReplacement；不要把原 value 改写到 TrackVolume/TrackPan/DeviceParam 后原样重放，那会写错参数"
                            ),
                            ("staticLaneNotApplicable", "Macro") => format!(
                                "`setParam` 不接受 `Macro`：宏没有静态写入通路。模板把 `{resolved}` 换成占位符并标 needsReplacement；不要把原 value 改写到 TrackVolume/TrackPan/DeviceParam 后原样重放，那会写错参数"
                            ),
                            ("staticLaneNotApplicable", "MidiCc") => format!(
                                "`setParam` 不接受 `MidiCc`：控制器自动化走 `yeban_edit_automation` 的 MidiCc 泳道。模板把 `{resolved}` 换成占位符并标 needsReplacement；不要把原 value 改写到 TrackVolume/TrackPan/DeviceParam 后原样重放，那会写错参数"
                            ),
                            ("invalidUlid", _) => format!(
                                "`{resolved}` 不是合法 ULID 且是必填标识：模板保留该字段并换成占位符、标 needsReplacement，把占位符换成真实实体的 26 字符 ULID 后重试；不要删掉该字段（必填，删除会报 missingField），也不要原样重放非法值"
                            ),
                            _ => format!(
                                "未知静态目标 `{received}`：`setParam` 的 lane 只能是 TrackVolume/TrackPan/DeviceParam。模板把 `{resolved}` 换成占位符并标 needsReplacement，确认要写的参数后填入对应 lane 再重试；不要把原 value 改写到其它 lane 后原样重放，那会写错参数"
                            ),
                        });
                    }
                    return None;
                }
                // Exact correction site inside the blamed batch op
                // (bare leaf `pitch` -> `ops[1].note.pitch`); enum and
                // clamp corrections below must land there, not on a
                // sibling op carrying the same leaf.
                let resolved_field = resolve_op_argument_field_path(template, data, field)
                    .unwrap_or_else(|| field.to_owned());
                // 枚举被拒：回填第一个合法候选（如 launchQuantization: Off）。
                if let Some(value) = data
                    .get("accepted")
                    .and_then(Value::as_array)
                    .or_else(|| data.get("allowed").and_then(Value::as_array))
                    .and_then(|items| items.first())
                    .cloned()
                {
                    // `supportedFormats` values belong to `format`, not to
                    // whatever field was rejected (ISS-MYADJUAA-81C8A9:
                    // boolean `contributions` received "wav").
                    if data.contains_key("supportedFormats") {
                        if field == "sampleRate"
                            && let Some(rate) = nearest_supported_sample_rate(
                                data,
                                argument_field_f64(template, field),
                            )
                            && set_argument_field(template, field, rate.clone())
                        {
                            return Some(format!(
                                "已将 `sampleRate` 替换为合法候选 {rate}；按本模板重试"
                            ));
                        }
                        if let Some(format) = value.as_str() {
                            apply_format_correction(template, format);
                            return Some(format!(
                                "已将 `format` 替换为合法候选 {value} 并同步输出路径扩展名；按本模板重试"
                            ));
                        }
                    } else if set_argument_field(template, &resolved_field, value.clone()) {
                        return Some(format!(
                            "已将 `{resolved_field}` 替换为合法候选 {value}；按本模板重试"
                        ));
                    }
                }
                // 数值越界：优先用错误数据里的 min/max 或 domainMin/domainMax（允许单边），
                // 其次 range:[min,max]（propose_section 一族的形状），再从 detail 解析；
                // durationTicks 这类只报 min 的错误也要能钳位。只带 range 而 detail
                // 无 a..=b 的错误（如 onsetsPerBar 超格位数）此前钳不了位，
                // nextStep 原样回带非法值重放死循环（ISS-MYB2JS31-736B4D）。
                let range_pair = data
                    .get("range")
                    .and_then(Value::as_array)
                    .and_then(|items| match items.as_slice() {
                        [lo, hi] => Some((lo.as_f64()?, hi.as_f64()?)),
                        _ => None,
                    })
                    .filter(|(lo, hi)| lo <= hi);
                let max_bound = data
                    .get("max")
                    .or_else(|| data.get("domainMax"))
                    .and_then(Value::as_f64)
                    .or_else(|| range_pair.map(|(_, hi)| hi));
                // ISS-MYA1YZSJ-1EFA92: an exclusive lower bound must not
                // clamp onto the bound itself (audition seconds<=0
                // "corrected" to seconds:0, looping forever). Step one
                // integral unit inside when that stays legal, else a
                // thirtieth of the span.
                let exclusive_min = data.get("exclusiveMin").and_then(Value::as_f64);
                let min_bound = match exclusive_min {
                    Some(bound) => {
                        let step = if bound.fract() == 0.0
                            && max_bound.is_none_or(|max| bound + 1.0 <= max)
                        {
                            1.0
                        } else if let Some(max) = max_bound {
                            (max - bound) / 30.0
                        } else {
                            1.0
                        };
                        Some(bound + step)
                    }
                    None => data
                        .get("min")
                        .or_else(|| data.get("domainMin"))
                        .and_then(Value::as_f64)
                        .or_else(|| range_pair.map(|(lo, _)| lo)),
                };
                let range = match (min_bound, max_bound) {
                    (Some(min), Some(max)) if min <= max => Some((Some(min), Some(max))),
                    (Some(min), None) => Some((Some(min), None)),
                    (None, Some(max)) => Some((None, Some(max))),
                    _ => range_from_detail(detail).map(|(min, max)| (Some(min), Some(max))),
                };
                // T-FIX-2020840: a rejected relative `delta` is bounded by
                // the effective value (`currentValue + delta` within
                // min..=max), not by clamping the delta itself. Compute
                // the largest legal delta so the template stays replayable.
                if reason == "paramValueOutOfRange"
                    && data.get("field").and_then(Value::as_str) == Some("delta")
                    && let Some(current) = data.get("currentValue").and_then(Value::as_f64)
                    && let Some((Some(min), Some(max))) = range
                    && let Some(requested) = argument_field_f64(template, &resolved_field)
                {
                    let applied = (current + requested).clamp(min, max);
                    let corrected = f64::from((applied - current) as f32);
                    if set_argument_field(template, &resolved_field, json!(corrected)) {
                        return Some(format!(
                            "已将 `{resolved_field}` 从越界增量修正为 {corrected}（当前值 {current}，结果 {applied}，合法值域 {min}..={max}）；按本模板重试"
                        ));
                    }
                }
                // ISS-MYBWK8KG-AE2649: an integer-only DeviceParam step
                // (osc1_wave 0.5 in 0..=8) clamps to itself, so resolve
                // to the nearest legal integer step; a clamp that leaves
                // a rejected DeviceParam value unchanged (discrete step
                // inside the range) is not a correction at all — fall
                // back to `needsReplacement` instead of claiming a fix
                // that replays the same illegal value.
                let clamped = range.and_then(|(min, max)| {
                    let value = clamped_argument_value(template, &resolved_field, min, max)?;
                    let value = if data.get("integerOnly").and_then(Value::as_bool) == Some(true)
                        && let Some(number) = value.as_f64()
                    {
                        let resolved = number
                            .round()
                            .clamp(min.unwrap_or(f64::MIN), max.unwrap_or(f64::MAX));
                        json!(resolved as i64)
                    } else {
                        value
                    };
                    if reason == "deviceParamOutOfRange"
                        && value.as_f64().is_some()
                        && value.as_f64() == argument_field_f64(template, &resolved_field)
                    {
                        return None;
                    }
                    Some((min, max, value))
                });
                if reason == "deviceParamOutOfRange" && range.is_some() && clamped.is_none() {
                    return None;
                }
                if let Some((min, max, value)) = clamped
                    && set_argument_field(template, &resolved_field, value.clone())
                {
                    let range_text = match (min, max) {
                        (Some(min), Some(max)) if exclusive_min.is_some() => {
                            format!("合法区间 ({}, {max}]", exclusive_min.unwrap_or(min))
                        }
                        (Some(min), Some(max)) => format!("合法区间 {min}..={max}"),
                        (Some(min), None) => format!("合法下界 {min}"),
                        (None, Some(max)) => format!("合法上界 {max}"),
                        (None, None) => String::new(),
                    };
                    return Some(format!(
                        "已将 `{resolved_field}` 从越界值修正为 {value}（{range_text}）；按本模板重试"
                    ));
                }
                // For other parameter rejections, only strip optional fields; never drop required keys.
                let is_required_top = !field.contains('.')
                    && !field.contains('[')
                    && call.tool.param(field).is_some_and(|p| p.required);
                if is_required_top {
                    let placeholder_val = call
                        .tool
                        .param(field)
                        .map(|p| range_aware_default(call.tool, p))
                        .unwrap_or_else(|| Value::from("<replace>"));
                    template.insert(field.to_owned(), placeholder_val);
                    return Some(locale.render(Msg::NextStepReplacedRequired, &[field]));
                }
                // ISS-MYAG7HZP-8E6D66: a rejected `deviceId` on a
                // `setParam` DeviceParam op has no default device to fall
                // back to; removing it and replaying unaddressed fails
                // `deviceAddressRequired`. Keep a placeholder in its place
                // and guide supplying a real address instead.
                if field == "deviceId"
                    && template
                        .get("ops")
                        .and_then(Value::as_array)
                        .is_some_and(|ops| {
                            ops.iter().any(|op| {
                                op.get("kind").and_then(Value::as_str) == Some("setParam")
                                    && op.get("lane").and_then(Value::as_str) == Some("DeviceParam")
                                    && op.get("deviceId").is_some()
                            })
                        })
                    && set_argument_field(template, field, Value::from("<replace>"))
                {
                    return Some(
                        "replaced rejected `deviceId` with a placeholder; DeviceParam has no \
                         default device, so supply a valid `deviceId` (26-character ULID; list \
                         devices via `yeban_query_project` or `yeban_query_engine_state`) or \
                         remove it and give `slotIndex` instead before retrying"
                            .to_owned(),
                    );
                }
                // 只有**顶层**可选字段才允许删除；裸叶名（例如 `durationTicks` /
                // `startTick`）经 resolve 指向 ops[].note.* 时绝不能走“删除可选字段”，
                // 否则必填音符字段被删，重试会落到 missingNoteDuration / missingField 死循环。
                if !field.contains('.')
                    && !field.contains('[')
                    && template.contains_key(field)
                    && remove_argument_field(template, field)
                {
                    return Some(locale.render(Msg::NextStepRemovedOptional, &[field]));
                }
                if let Some(resolved) = resolve_op_argument_field_path(template, data, field)
                    && (resolved.contains('.') || resolved.contains('['))
                {
                    let leaf = resolved
                        .rsplit(['.', '['])
                        .next()
                        .unwrap_or(resolved.as_str())
                        .trim_end_matches(']');
                    let scene_patch_field = matches!(reason, "sceneTempoMustBeNumberOrNull")
                        || reason.starts_with("sceneColorMustBe")
                        || reason.starts_with("sceneNameMustBe");
                    // T-FIX-2021068: a rejected scalar `value` must
                    // never be guessed as a concrete 0 claimed legal:
                    // replaying it wrote an unrequested 0 dB
                    // (TrackVolume) or stayed out of range
                    // (cutoff_hz 20..=20000). Use a marked
                    // placeholder; mark_placeholders flags the
                    // template needsReplacement.
                    let replacement = match leaf {
                        // setScene 的 `scene.{name,tempo,color}` 类型/格式被拒：
                        // 保留原字段位置并换成占位符，不能静默丢掉 tempo 让模板
                        // 重放成无 tempo 的更新，也不回带刚被拒的坏值。
                        "name" | "tempo" | "color" if scene_patch_field => Some(json!("<replace>")),
                        // T-FIX-2021103 & ISS-MYC4TDR2-0D0585: a map-point tick has minimum
                        // 1, and duplicate/unsorted/ambiguous batch ticks must never rewrite
                        // points[0].tick to 0 (could overwrite an existing tick-0 point).
                        "tick"
                            if map_point_tick_rejection(data)
                                || matches!(
                                    data.get("reason").and_then(Value::as_str),
                                    Some(
                                        "duplicatePointTicksInBatch"
                                            | "pointsNotSortedInBatch"
                                            | "automationTickAmbiguous"
                                    )
                                ) =>
                        {
                            Some(json!("<replace>"))
                        }
                        "startTick" | "tick" => Some(json!(0)),
                        "value" => Some(json!("<replace>")),
                        "bpm" => Some(json!(120)),
                        "durationTicks" => Some(json!(480)),
                        "pitch" => Some(json!(60)),
                        "velocity" => Some(json!(100)),
                        _ => None,
                    };
                    if let Some(replacement) = replacement
                        && set_argument_field(template, &resolved, replacement.clone())
                    {
                        if scene_patch_field {
                            return Some(format!(
                                "replaced rejected nested `{resolved}` with a placeholder; fix the \
                                 scene field before retrying (`name`: non-empty string; `tempo`: \
                                 number in BPM range or null to clear; `color`: hex color string \
                                 or null); do not replay verbatim"
                            ));
                        }
                        if leaf == "value" {
                            return Some(format!(
                                "replaced invalid nested `{resolved}` with a placeholder; \
                                 fill a finite number within the parameter's legal range \
                                 before retrying; do not replay verbatim"
                            ));
                        }
                        if leaf == "tick" && replacement == json!("<replace>") {
                            return Some(format!(
                                "replaced invalid nested `{resolved}` with a placeholder; \
                                 fill an integer tick >= 1 (tick 0 belongs to the project \
                                 tempo / time signature itself) before retrying; \
                                 do not replay verbatim"
                            ));
                        }
                        return Some(locale.render(
                            Msg::NextStepReplacedNested,
                            &[&resolved, &replacement.to_string()],
                        ));
                    }
                }
            }
            match reason {
                "invalidParameterRange" => {
                    let key = first_backticked(detail)?;
                    let (min, max) = range_from_detail(detail)?;
                    let value = clamped_argument_value(template, key, Some(min), Some(max))?;
                    if !set_argument_field(template, key, value.clone()) {
                        return None;
                    }
                    Some(format!(
                        "已将 `{key}` 从越界值修正为 {value}（合法区间 {min}..={max}）；按本模板重试"
                    ))
                }
                _ => None,
            }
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
                fixed.push(json!({"kind": "<replace>"}));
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
fn mark_placeholders(mut next: Value, locale: Locale) -> Value {
    let obj = some_or_return!(next.as_object_mut(), next);
    let args = some_or_return!(obj.get("arguments").cloned(), next);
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
    let note = locale.render(Msg::PlaceholderSuffix, &[&fields.join(", ")]);
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    // Idempotent: several nextStep builders mark placeholders and the
    // domain wrapper marks again; the warning must appear once
    // (ISS-MYANI8UE-F09772 duplicated it verbatim, and a second mark
    // with a different placeholder list would duplicate it with a
    // stale list, ISS-MYC8EX2K-526CB8). Strip any earlier copy of the
    // warning before appending the current one. `⛔` is a stable marker
    // shared by all localized suffix translations; also strips legacy
    // Chinese suffixes from persisted/caller-visible actions.
    let base = action
        .split('⛔')
        .next()
        .unwrap_or_default()
        .trim_end_matches(|ch: char| ch.is_whitespace() || ch == '；' || ch == ';')
        .to_owned();
    obj.insert(
        "action".to_owned(),
        Value::from(if base.is_empty() {
            note
        } else {
            format!("{base}; {note}")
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

/// T-FIX-1103 / Batch 20 #30：占位符判定的唯一事实源。
/// 仅拦截模板占位符形态（如 `<replace>` / `<project path>` / `<track-id>` / `<your_path>`），
/// 放行 `<verse>` / `<chorus>` / `<ff>` / `<hi-hat>` 等合法音乐命名。
#[must_use]
pub fn is_placeholder(value: &str) -> bool {
    placeholder_token(value).is_some()
}

fn is_placeholder_inner(inner: &str) -> bool {
    let normalized = inner.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let stem = [
        ".wav",
        ".flac",
        ".mp3",
        ".ogg",
        ".mid",
        ".midi",
        ".musicxml",
        ".xml",
        ".mxl",
        ".yeban",
        ".json",
    ]
    .iter()
    .find_map(|ext| normalized.strip_suffix(ext))
    .unwrap_or(&normalized);
    if stem.is_empty()
        || !stem.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' ' || c == '-' || c == '_'
        })
    {
        return false;
    }
    if stem.contains(' ') {
        return true;
    }
    const SINGLE_WORDS: &[&str] = &[
        "replace",
        "placeholder",
        "todo",
        "tbd",
        "xxx",
        "path",
        "file",
        "dir",
        "output",
        "out",
        "master",
        "dest",
        "target",
        "id",
        "uuid",
        "ulid",
        "token",
        "url",
        "name",
        "value",
        "text",
        "foo",
        "bar",
        "baz",
        "example",
        "sample",
        "dummy",
        "stub",
        "track",
        "clip",
        "device",
        "asset",
        "project",
        "proposal",
        "preset",
    ];
    const COMPOUND_PARTS: &[&str] = &[
        "replace",
        "placeholder",
        "your",
        "my",
        "insert",
        "enter",
        "todo",
        "tbd",
        "xxx",
        "id",
        "path",
        "dir",
        "file",
        "output",
        "out",
        "master",
        "dest",
        "target",
        "name",
        "here",
        "ulid",
        "uuid",
        "token",
        "url",
        "example",
        "sample",
        "value",
        "key",
    ];
    if stem.contains('-') || stem.contains('_') {
        return stem
            .split(['-', '_'])
            .any(|part| COMPOUND_PARTS.contains(&part));
    }
    SINGLE_WORDS.contains(&stem)
}

/// 从任意字符串里取出第一个占位符 token（如路径 `/tmp/x/<replace>` → `<replace>`）。
#[must_use]
pub fn placeholder_token(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    for start in 0..bytes.len() {
        if bytes[start] != b'<' {
            continue;
        }
        let rel = some_or_continue!(value[start + 1..].find('>'));
        let end = start + 1 + rel;
        let inner = &value[start + 1..end];
        if is_placeholder_inner(inner) {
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

/// T-FIX-2021222: shared guidance for every `sampleRate` rejection.
const SAMPLE_RATE_NEXT_STEP_ACTION: &str = "被拒的 `sampleRate` 不合法：模板保留原值并标 needsReplacement。\
     按 error.data 的合法候选（supported / supportedSampleRates / allowed，或 min..=max 区间）\
     显式改成你要的合法采样率后重试；不要原样重放，模板不会替你删掉 \
     （那会按工程/缺省采样率导出）或改写成猜测的合法值（那会按错误采样率导出）";

fn next_step_for_domain(
    call: &ToolCall,
    code: &str,
    data: &Map<String, Value>,
    path: Option<&str>,
    accepted: &[Value],
    domain: &Domain,
) -> Value {
    mark_placeholders(
        next_step_for_domain_inner(call, code, data, path, accepted, domain),
        domain.locale(),
    )
}

fn next_step_for_domain_inner(
    call: &ToolCall,
    code: &str,
    data: &Map<String, Value>,
    path: Option<&str>,
    accepted: &[Value],
    domain: &Domain,
) -> Value {
    // 打开失败的路径/损坏原因各异，不能把被拒调用原样带回去重放；
    // 给明确的可修正方向并标记 needsReplacement（不捏造假实参）。
    if call.tool.name == "yeban_open_project" {
        return json!({
            "action": "按 error.data.detail 修正打开实参：确认 path 指向存在的工程文件；要在新路径新建空工程则改用未占用 path + create:true；损坏或不支持的容器先备份/换文件。不要原样重放本次被拒调用。",
            "needsReplacement": true,
        });
    }
    match data.get("reason").and_then(Value::as_str) {
        Some("beatFileInvalid") => {
            return json!({
                "tool": call.tool.name,
                "arguments": Value::Object(call.arguments.clone()),
                "needsReplacement": true,
                "action": "beat 文件内容不合法：保留原字符串 path 不变，按 error.data.detail/hint 修正 beat 文件（时间戳秒、严格递增、至少 2 个 beat、隐含 BPM 在合法范围）后用原 path 重试；不要修改 path 或改成数字",
            });
        }
        Some("beatFileUnreadable") => {
            return json!({
                "tool": call.tool.name,
                "arguments": Value::Object(call.arguments.clone()),
                "needsReplacement": true,
                "action": "beat 文件读不到：确认 path 指向存在且可读的 .csv/.json beat 文件，或把 path 换成正确文件路径（必须是字符串）后重试",
            });
        }
        Some("saveAsTargetExists") => {
            let mut arguments = call.arguments.clone();
            arguments.insert("path".to_owned(), Value::from("<replace>"));
            return mark_placeholders(
                json!({
                    "tool": call.tool.name,
                    "arguments": Value::Object(arguments),
                    "needsReplacement": true,
                    "action": "另存为的目标已存在且本工具无 overwrite：必须把 `path` 换成未占用的新路径另存；省略 `path` 会原地保存当前工程，不要照旧重放。把占位符替换为真实新路径后重试",
                }),
                domain.locale(),
            );
        }
        _ => {}
    }
    // ISS-MYB1UQBM-CF1B73: conflicting or sole DeviceParam addressing
    // must never be "repaired" by deleting the rejected field and
    // keeping its conflicting counterpart (`slotIndex` / `paramIndex`),
    // which replays successfully onto the wrong device or parameter;
    // deleting the sole `paramName` likewise falls back to
    // `paramIndex` 0. A non-numeric or non-finite value must not be
    // silently substituted with a writable number either. Keep the
    // original arguments whole, mark the template `needsReplacement`,
    // and make the caller resolve the conflict explicitly. When the
    // error carries accepted candidates (e.g. a valid example value),
    // the generic correction below still applies.
    let conflict_action: Option<String> = match data.get("reason").and_then(Value::as_str) {
        Some("deviceIdSlotMismatch") => Some(
            "`deviceId` 与 `slotIndex` 指向不同设备：模板保留两者原样并标 needsReplacement。\
             二选一后重试：删 `slotIndex` 只用 `deviceId` 写身份指向的设备，或删 `deviceId` \
             只用 `slotIndex` 写该槽现设备（先确认槽位现设备就是目标）；不要原样重放，\
             机械删一留一会静默写到另一台设备"
                .to_owned(),
        ),
        Some("paramNameIndexMismatch") => Some(
            "`paramName` 与 `paramIndex` 指向不同参数：模板保留两者原样并标 needsReplacement。\
             二选一后重试：删 `paramIndex` 只用 `paramName` 写名字指向的参数，或删 `paramName` \
             只用 `paramIndex` 写下标指向的参数（先确认下标现参数就是目标）；不要原样重放，\
             机械删一留一会静默写到另一个参数"
                .to_owned(),
        ),
        Some("paramNameNotFound" | "paramNameAmbiguous") => Some(
            "`paramName` 没有定到唯一参数：模板保留原 `paramName` 并标 needsReplacement。\
             按 error.data.availableParamNames 改成可用名字，或改用 `paramIndex` 点名下标后重试；\
             不要删掉 `paramName` 原样重放（会回退到 paramIndex 缺省值写错参数）"
                .to_owned(),
        ),
        Some(
            "nonFiniteValue"
            | "valueMustBeNumber"
            | "valueMustBeNumberOrNull"
            | "valueUnderflowsToZero",
        )
            if accepted.is_empty() =>
        {
            Some(
                "被拒字段必须是 f32 可表示的有限数字（非零值不得下溢为 0）：模板保留原参数并标 needsReplacement。\
                 把该字段改成这样的数字后重试；不要原样重放，模板不会替你删掉该字段或填入可写数值"
                    .to_owned(),
            )
        }
        // ISS-MYB1MGXJ-E1BCDB: an equal/reversed export range must not be
        // "repaired" by deleting the optional `startTick` (or rewriting a
        // nested `outputs[].startTick` to 0) while keeping `endTick`:
        // replaying that template exports `[0, endTick)`, a different
        // range than requested. Keep both endpoints verbatim and make
        // the caller pick a non-empty range explicitly; `0/0` likewise
        // must not come back as an executable `endTick: 0` template.
        Some(
            "invalidExportRange"
            | "invalidRenderRange"
            | "renderOutputsInvalidRange"
            | "sectionRangeEmpty",
        ) => Some(domain.locale().render(Msg::RangeOrderAction, &[])),
        // Same issue, illegal tick value (negative / fractional): never
        // substitute `0` (doomed for `endTick`, silently re-scoped for
        // `startTick`) and never drop the field (full-length export).
        Some("invalidRangeTick") => Some(domain.locale().render(Msg::RangeTickAction, &[])),
        // T-FIX-2021103: a tempo / time-signature map-point tick must
        // be >= 1; never "correct" it to 0 claimed legal (replay loops
        // on `tempoMapZeroTick`) and never guess tick 1 (an unrequested
        // map point write). Keep the original tick and make the caller
        // pick the map point explicitly.
        // T-FIX-2021222: an illegal `sampleRate` must never be
        // "repaired" by deleting the optional field (replay exports
        // at the project/default rate) or rewriting it to a guessed
        // legal rate (nearest/first candidate, clamped bound): both
        // replay into a successful export at a rate nobody asked
        // for. Keep the rejected value verbatim and make the caller
        // pick a legal rate explicitly.
        Some("sampleRateOutOfRange" | "lossyUnsupportedSampleRate" | "sampleRateUnsupported") => {
            Some(SAMPLE_RATE_NEXT_STEP_ACTION.to_owned())
        }
        Some(_) if data.get("field").and_then(Value::as_str) == Some("sampleRate") => {
            Some(SAMPLE_RATE_NEXT_STEP_ACTION.to_owned())
        }
        Some(_) if map_point_tick_rejection(data) => Some(
            "映射点 tick 不合法：模板保留原值并标 needsReplacement。把 `tick` 改成 \
             ≥ 1 的整数后重试（tick 0 属于工程速度/拍号本身，分别归 \
             `setTempo`/`setTimeSignature`）；不要原样重放，模板不会替你把 \
             `tick` 填成 0 或猜一个映射点位置"
                .to_owned(),
        ),
        _ => None,
    };
    if let Some(action) = conflict_action {
        return json!({
            "tool": call.tool.name,
            "arguments": Value::Object(minimal_arguments(call.tool, Some(&call.arguments), domain)),
            "needsReplacement": true,
            "action": action,
        });
    }
    // ISS-MY7B8E6V-CF3CF2: ambiguous name errors carried the same name back
    // in nextStep, so literal replay looped on the same ambiguity. Point the
    // template at an explicit id placeholder (or strip the conflicting name
    // when the explicit id is already present) and explain the candidates.
    match data.get("reason").and_then(Value::as_str) {
        Some("ambiguousTrackName") => {
            let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
            template.remove("trackName");
            template.insert("trackId".to_owned(), Value::from("<replace>"));
            return mark_placeholders(
                json!({
                    "tool": call.tool.name,
                    "arguments": Value::Object(template),
                    "needsReplacement": true,
                    "action": "同名音轨有多个候选（见 error.data.candidates）：把 `trackName` 换成候选之一的 `trackId` 或改用 `trackIndex` 后重试；不要原样重放同名 trackName",
                }),
                domain.locale(),
            );
        }
        Some("ambiguousClipName") => {
            let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
            template.remove("clipName");
            template.insert("clipId".to_owned(), Value::from("<replace>"));
            return mark_placeholders(
                json!({
                    "tool": call.tool.name,
                    "arguments": Value::Object(template),
                    "needsReplacement": true,
                    "action": "同名片段有多个候选（见 error.data.candidates）：把 `clipName` 换成候选之一的 `clipId` 后重试；不要原样重放同名 clipName",
                }),
                domain.locale(),
            );
        }
        Some("trackRefConflict") if data.get("providedTrackId").is_some() => {
            let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
            template.remove("trackName");
            template.remove("trackIndex");
            return json!({
                "tool": call.tool.name,
                "arguments": Value::Object(template),
                "action": "显式 trackId 与该同名轨候选不匹配：去掉冲突的 `trackName`/`trackIndex`，或改成 error.data.candidates 之一对应的显式引用后重试",
            });
        }
        Some("clipRefConflict") if data.get("providedClipId").is_some() => {
            let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
            template.remove("clipName");
            return json!({
                "tool": call.tool.name,
                "arguments": Value::Object(template),
                "action": "显式 clipId 与该同名片段候选不匹配：去掉冲突的 `clipName`，或改成 error.data.candidates 之一的 `clipId` 后重试",
            });
        }
        _ => {}
    }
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
        return mark_placeholders(
            json!({
                "tool": call.tool.name,
                "arguments": template,
                "needsReplacement": true,
                "action": format!(
                    "fill missing required key `{field}` (expected {expected}) inside `ops` before retrying; do not replay verbatim"
                )
            }),
            domain.locale(),
        );
    }
    match data.get("reason").and_then(Value::as_str) {
        Some("engineUnavailable") => {
            return json!({
                "tool": "yeban_query_engine_state",
                "arguments": {},
                "action": "当前是独立 stdio 形态，不托管引擎，请勿在 stdio 内原样重放 launch_scene；应改在带 GUI 的进程内控制面调用，或仅查询引擎状态"
            });
        }
        Some("duplicatePointTicksInBatch") => {
            // ISS-MYC4TDR2-0D0585: never rewrite points[0].tick to 0 (could overwrite an existing tick-0 point).
            return json!({
                "tool": call.tool.name,
                "arguments": {},
                "needsReplacement": true,
                "action": "同批 points 含重复 tick：先移除或合并重复 tick 的条目（不要改成 tick 0，避免覆盖已有 tick 0 的点），并保持 tick 升序后重试"
            });
        }
        Some("automationTickAmbiguous") => {
            // ISS-MY637HQ4-927E6C: guide caller to pick an explicit pointId instead of replaying tick.
            return json!({
                "tool": call.tool.name,
                "arguments": {},
                "needsReplacement": true,
                "action": "该 tick 存在多个自动化点：改用 data.candidatePointIds 中的精确 pointId 重试，不要原样重放按 tick 寻址的调用"
            });
        }
        Some("proposalNotOpen" | "proposalAlreadyMerged" | "proposalAlreadyRejected") => {
            return json!({
                "tool": "yeban_list_proposals",
                "arguments": {},
                "action": "该提案已是终态（或不是 open），原样重放不会成功；先用 yeban_list_proposals 查看当前仍可操作的提案"
            });
        }
        Some("exportTargetExists") => {
            if call.tool.param("overwrite").is_some() {
                let mut arguments = call.arguments.clone();
                arguments.insert("overwrite".to_owned(), Value::Bool(true));
                return json!({
                    "tool": call.tool.name,
                    "arguments": Value::Object(arguments),
                    "action": "目标已存在：优先换一个空输出路径；若确认覆盖，按此模板带 overwrite:true 重试（不要再原样重放被拒调用）"
                });
            }
            return json!({
                "tool": "yeban_query_project",
                "arguments": {},
                "action": "目标已存在且本工具无 overwrite 参数：换一个新的输出路径后重试，不要原样重放"
            });
        }
        Some("no-history" | "no-redo") => {
            return json!({
                "tool": "yeban_query_project",
                "arguments": {},
                "action": "当前没有可撤销/重做的历史：不要原样重放 yeban_undo / yeban_redo；先用 query_project 确认工程状态，或先执行一次可撤销编辑/撤销一步再试"
            });
        }
        // T-FIX-2021369: a frozen-track rejection (reason trackFrozen,
        // e.g. automation edits on a frozen track) recovers the same way
        // as alreadyFrozen: unfreeze first, never replay the edit verbatim.
        Some("alreadyFrozen" | "trackFrozen") => {
            let mut args = Map::new();
            if let Some(tid) = data
                .get("trackId")
                .or_else(|| call.arguments.get("trackId"))
                .cloned()
            {
                args.insert("trackId".to_owned(), tid);
            } else if let Some(tname) = call.arguments.get("trackName").cloned() {
                args.insert("trackName".to_owned(), tname);
            } else if let Some(tidx) = call.arguments.get("trackIndex").cloned() {
                args.insert("trackIndex".to_owned(), tidx);
            } else {
                args.insert("trackId".to_owned(), Value::from("<replace>"));
            }
            return mark_placeholders(
                json!({
                    "tool": "yeban_unfreeze_track",
                    "arguments": Value::Object(args),
                    "action": domain.locale().render(Msg::NextStepAlreadyFrozen, &[])
                }),
                domain.locale(),
            );
        }
        Some("notFrozen") => {
            let mut args = Map::new();
            if let Some(tid) = data
                .get("trackId")
                .or_else(|| call.arguments.get("trackId"))
                .cloned()
            {
                args.insert("trackId".to_owned(), tid);
            } else if let Some(tname) = call.arguments.get("trackName").cloned() {
                args.insert("trackName".to_owned(), tname);
            } else if let Some(tidx) = call.arguments.get("trackIndex").cloned() {
                args.insert("trackIndex".to_owned(), tidx);
            } else {
                args.insert("trackId".to_owned(), Value::from("<replace>"));
            }
            args.insert("autoMerge".to_owned(), Value::Bool(true));
            return mark_placeholders(
                json!({
                    "tool": "yeban_freeze_track",
                    "arguments": Value::Object(args),
                    "action": domain.locale().render(Msg::NextStepNotFrozen, &[])
                }),
                domain.locale(),
            );
        }
        _ => {}
    }
    if let Some("removeTrackTakesNoOtherOps" | "removeTrackIsNotPlacement") =
        data.get("reason").and_then(Value::as_str)
    {
        let only_remove: Vec<Value> = call
            .arguments
            .get("ops")
            .and_then(Value::as_array)
            .map(|items| {
                // ISS-MY6QR3OK-9DF3BE: keep only ONE removeTrack op so replaying never loops on 2+ removeTracks.
                items
                    .iter()
                    .filter(|item| item.get("kind").and_then(Value::as_str) == Some("removeTrack"))
                    .take(1)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if !only_remove.is_empty() {
            let mut arguments = Map::new();
            arguments.insert("ops".to_owned(), Value::Array(only_remove));
            return json!({
                "tool": call.tool.name,
                "arguments": Value::Object(arguments),
                "action": "removeTrack 必须单独成一次调用：先按此 arguments 只提交 removeTrack；原批里其余 ops 另起一次调用提交，不要连 removeTrack 一起重放"
            });
        }
    }
    if data.get("reason").and_then(Value::as_str) == Some("opsValidationFailed") {
        let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
        template.insert("ops".to_owned(), placeholder_ops_argument());
        return json!({
            "tool": call.tool.name,
            "arguments": template,
            "needsReplacement": true,
            "action": "按 error.data.errors[] 的 opIndex/field 修正每一条后重试；禁止把模板里的占位 ops 原样重放"
        });
    }
    if data.contains_key("supportedKinds") {
        let transport_kind = data
            .get("received")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| unknown_ops_kind(call, data).map(|(_, kind)| kind))
            .is_some_and(|kind| is_transport_like_kind(&kind));
        if transport_kind {
            return json!({
                "needsReplacement": true,
                "action": "stdio 形态不提供 play/seek/playhead 等 transport 播放/定位 op；不要重试该 kind。yeban_edit_notes 只能编辑工程内容（setTransportConfig 仅配置节拍器/预备拍/量化）；完整 kind 清单见 tools/list 的 yeban_edit_notes.ops.items"
            });
        }
        let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
        template.insert("ops".to_owned(), placeholder_ops_argument());
        return json!({
            "tool": call.tool.name,
            "arguments": template,
            "needsReplacement": true,
            "action": "把 `ops` 里的未知 `kind` 换成受支持的 kind（完整清单见 tools/list 的 yeban_edit_notes.ops.items；error.data.supportedKinds 仅列前 8 个示例）后重试；禁止把占位符原样重放"
        });
    }
    if code == "ENTITY_NOT_FOUND" {
        let missing_id = data
            .get("trackId")
            .or_else(|| data.get("clipId"))
            .or_else(|| data.get("deviceId"))
            .or_else(|| data.get("sectionId"))
            .or_else(|| data.get("sceneId"))
            .or_else(|| data.get("entityId"))
            .or_else(|| data.get("placementId"))
            .or_else(|| data.get("assetId"))
            .and_then(Value::as_str);
        let matching: Vec<_> = match missing_id {
            Some(id) if !id.is_empty() => domain
                .open_proposals()
                .into_iter()
                .filter(|proposal| format!("{:?}", proposal.ops).contains(id))
                .collect(),
            _ => Vec::new(),
        };
        if !matching.is_empty() {
            let ids: Vec<String> = matching
                .iter()
                .map(|proposal| proposal.id.to_canonical_string())
                .collect();
            let mut arguments = Map::new();
            arguments.insert("proposalId".to_owned(), Value::from(ids[0].clone()));
            let mut next = json!({
                "tool": "yeban_merge_proposal",
                "arguments": arguments,
                "action": format!(
                    "requested entity exists in an unmerged proposal; merge proposalId first and retry: {}",
                    ids.join(", ")
                ),
            });
            if let Some(object) = next.as_object_mut() {
                object.insert(
                    "proposalIds".to_owned(),
                    Value::from(
                        matching
                            .iter()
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
        "TRACK_NOT_FOUND" | "CLIP_NOT_FOUND" | "ENTITY_NOT_FOUND" => {
            // ISS-MXSM8H4O-C0FB81 / ISS-MXT2CZP8-26563B / ISS-MY6SHBVG-1F2B38 / ISS-MY6SX2BL-95E77C:
            // Route specialized not-found reasons to the right tool/selector instead of full query_project {}.
            match data.get("reason").and_then(Value::as_str).unwrap_or("") {
                "renderNotFound" => json!({
                    "tool": "yeban_render_master_start",
                    "arguments": {},
                    "action": "该 renderId 不在当前会话任务表里；用 yeban_render_master_start 启动新渲染，或核对返回的 renderId"
                }),
                "deviceNotFound" => json!({
                    "tool": "yeban_query_project",
                    "arguments": {"fields": ["tracks"]},
                    "action": domain.locale().render(Msg::RecoveryReadEntitiesNextStep, &[])
                }),
                "routingEdgeNotFound" => json!({
                    "tool": "yeban_query_project",
                    "arguments": {"fields": ["routing_graph"]},
                    "action": domain.locale().render(Msg::RecoveryReadEntitiesNextStep, &[])
                }),
                _ => json!({
                    "tool": "yeban_query_project",
                    "arguments": {},
                    "action": domain.locale().render(Msg::RecoveryReadEntitiesNextStep, &[])
                }),
            }
        }
        "CONFLICT" if data.get("reason").and_then(Value::as_str) == Some("externalFileChanged") => {
            json!({
                "tool": call.tool.name,
                "arguments": {
                    "force": true
                },
                "needsReplacement": true,
                "action": "磁盘工程文件在打开/上次保存后已变化或被删除；先核对是否要覆盖外部改动——确认覆盖则带 force:true 重试保存（或另存到新 path），否则重新 yeban_open_project 读取磁盘版本"
            })
        }
        "PROPOSAL_NOT_FOUND" => json!({
            "tool": "yeban_list_proposals",
            "arguments": {},
            "action": domain.locale().render(Msg::ProposalNotFoundAction, &[])
        }),
        "NO_ACTIVE_PROJECT" => json!({
            "tool": "yeban_open_project",
            "arguments": {"path": "<project path>"},
            "action": "先打开目标工程；还没有工程时用同一工具的 `create: true` 新建一个，再调用"
        }),
        "STYLE_NOT_FOUND" => {
            let suggested = data
                .get("suggested")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .cloned();
            if let Some(pick) = suggested {
                let mut step = next_step_with_arguments(
                    call.tool.name,
                    corrected_with_value(call, path, pick),
                );
                if let Value::Object(map) = &mut step {
                    map.insert(
                        "action".to_owned(),
                        Value::from("改用建议的相近样式/预制重试"),
                    );
                }
                step
            } else if !accepted.is_empty() {
                // ISS-MY7GZIQK-B92CA2: never silently substitute accepted.first() (e.g. afro_cuban);
                // emit a marked placeholder with needsReplacement: true so literal replay cannot pick wrong genre.
                let mut step = next_step_with_arguments(
                    call.tool.name,
                    corrected_with_value(call, path, Value::from("<replace>")),
                );
                if let Value::Object(map) = &mut step {
                    map.insert("needsReplacement".to_owned(), Value::Bool(true));
                    map.insert(
                        "action".to_owned(),
                        Value::from(
                            "未找到匹配样式；请从 availablePresets/availableStyles 中选一个有效值替换占位符后重试（不自动替选其他流派）",
                        ),
                    );
                }
                step
            } else {
                json!({
                    "action": "传入 error.data.availablePresets 或 availableStyles 中的有效样式名重试（无可用样式时请检查内置预制目录）"
                })
            }
        }
        // ISS-MYAR0XQG-04B791: lane/ULID rejections carry allowed
        // candidates, but substituting the first candidate retargets
        // the write to a different parameter/entity; those go through
        // the placeholder path in `sanitize_next_step_arguments`.
        "INVALID_PARAMETER_RANGE"
            if !accepted.is_empty()
                && path.is_some()
                && !matches!(
                    data.get("reason").and_then(Value::as_str),
                    Some("unknownStaticLane" | "staticLaneNotApplicable" | "invalidUlid")
                ) =>
        {
            with_hint_action(
                next_step_with_arguments(
                    call.tool.name,
                    corrected_with_accepted(call, data, path, accepted[0].clone()),
                ),
                data,
            )
        }
        _ => {
            let mut template = minimal_arguments(call.tool, Some(&call.arguments), domain);
            let sanitized =
                sanitize_next_step_arguments(call, data, &mut template, domain.locale());
            let needs_replacement = sanitized.is_none();
            let action = sanitized
                .or_else(|| {
                    data.get("hint")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| {
                    "fix the argument identified by error.data before retrying; do not replay verbatim".to_owned()
                });
            let mut step = json!({
                "tool": call.tool.name,
                "arguments": Value::Object(template),
                "action": action
            });
            if needs_replacement && let Some(obj) = step.as_object_mut() {
                obj.insert("needsReplacement".to_owned(), Value::Bool(true));
            }
            mark_placeholders(step, domain.locale())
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
fn next_step_for_template(
    spec: Option<&ToolSpec>,
    tool_name: &str,
    template: Map<String, Value>,
    dropped: Option<&str>,
    locale: Locale,
) -> Value {
    let Some(spec) = spec else {
        return mark_placeholders(next_step_with_arguments(tool_name, template), locale);
    };
    if let Some(name) = dropped {
        let mut step = next_step_with_action(tool_name, template, omitted_param_note(spec, name));
        if let Some(obj) = step.as_object_mut() {
            obj.insert("needsReplacement".to_owned(), Value::Bool(true));
        }
        return mark_placeholders(step, locale);
    }
    match omitted_required(spec, &template) {
        Some(note) => {
            let mut step = next_step_with_action(tool_name, template, note);
            if let Some(obj) = step.as_object_mut() {
                obj.insert("needsReplacement".to_owned(), Value::Bool(true));
            }
            mark_placeholders(step, locale)
        }
        None => mark_placeholders(next_step_with_arguments(tool_name, template), locale),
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
    arguments.remove(crate::tools::IDEMPOTENCY_KEY_PARAM);
    if let Some(path) = path {
        if set_argument_field(&mut arguments, path, value.clone()) {
            return arguments;
        }
        let trimmed = path.strip_prefix("arguments.").unwrap_or(path);
        // Only insert top-level keys directly; never flatten a nested path leaf into an unknown top-level arg.
        if !trimmed.contains('.') && !trimmed.contains('[') {
            arguments.insert(trimmed.to_owned(), value);
        }
    }
    arguments
}

/// Write an accepted candidate into the field it actually belongs to.
///
/// `supportedFormats` candidates are `format` values even when the
/// rejected field is something else (ISS-MYADJUAA-81C8A9: boolean
/// `contributions` received "wav"), and a `sampleRate` rejection that
/// carries `supportedSampleRates` must be corrected with a rate, not a
/// format name. Changing `format` also moves the output path extension
/// with it (ISS-MYAD4A9H-830EE1: format wav with a `.flac` path), so
/// the resulting arguments replay verbatim.
fn corrected_with_accepted(
    call: &ToolCall,
    data: &Map<String, Value>,
    path: Option<&str>,
    value: Value,
) -> Map<String, Value> {
    if data.contains_key("supportedFormats") {
        if path == Some("sampleRate")
            && let Some(rate) = nearest_supported_sample_rate(
                data,
                argument_field_f64(&call.arguments, "sampleRate"),
            )
        {
            return corrected_with_value(call, path, rate);
        }
        if let Some(format) = value.as_str() {
            let mut arguments = corrected_with_value(call, Some("format"), value.clone());
            sync_output_path_extensions(&mut arguments, format);
            return arguments;
        }
    }
    corrected_with_value(call, path, value)
}

/// Set `format` on a template and sync output path extensions to it.
fn apply_format_correction(template: &mut Map<String, Value>, format: &str) {
    template.insert("format".to_owned(), Value::from(format));
    sync_output_path_extensions(template, format);
}

/// Move `path` (and any `outputs[].path`) extensions to `format`; the
/// render guard requires the extension to equal the format name.
fn sync_output_path_extensions(arguments: &mut Map<String, Value>, format: &str) {
    if let Some(path) = arguments.get("path").and_then(Value::as_str) {
        let synced = with_format_extension(path, format);
        arguments.insert("path".to_owned(), Value::from(synced));
    }
    if let Some(outputs) = arguments.get_mut("outputs").and_then(Value::as_array_mut) {
        for output in outputs {
            if let Some(path) = output.get("path").and_then(Value::as_str) {
                let synced = with_format_extension(path, format);
                if let Some(object) = output.as_object_mut() {
                    object.insert("path".to_owned(), Value::from(synced));
                }
            }
        }
    }
}

fn with_format_extension(path: &str, format: &str) -> String {
    let name_start = path.rfind(['/', '\\']).map_or(0, |index| index + 1);
    match path[name_start..].rfind('.') {
        Some(dot) if dot > 0 => format!("{}.{format}", &path[..name_start + dot]),
        _ => format!("{path}.{format}"),
    }
}

/// Nearest entry of `supportedSampleRates` to `current` (first when the
/// current rate is unknown).
fn nearest_supported_sample_rate(data: &Map<String, Value>, current: Option<f64>) -> Option<Value> {
    let rates = data.get("supportedSampleRates")?.as_array()?;
    let Some(current) = current else {
        return rates.first().cloned();
    };
    rates
        .iter()
        .filter_map(|rate| rate.as_f64().map(|hz| (hz, rate)))
        .min_by(|(left, _), (right, _)| {
            (left - current)
                .abs()
                .total_cmp(&(right - current).abs())
                .then_with(|| left.total_cmp(right))
        })
        .map(|(_, rate)| rate.clone())
        .or_else(|| rates.first().cloned())
}

fn corrected_argument(
    spec: &ToolSpec,
    arguments: Option<&Map<String, Value>>,
    name: &str,
    domain: &Domain,
) -> Map<String, Value> {
    let mut template = minimal_arguments(spec, arguments, domain);
    if let Some(param) = spec.param(name) {
        if spec.name == "yeban_edit_notes" && name == "ops" {
            template.insert(name.to_owned(), placeholder_ops_argument());
        } else if let Some(value) = placeholder(spec, param, domain) {
            template.insert(name.to_owned(), value);
        } else {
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
    // Use valid Crockford Base32 `'0'` so 26-char ULID length placeholders remain syntactically valid.
    let fill = if min == Some(26) { "0" } else { "a" };
    template.insert(
        name.to_owned(),
        Value::from(fill.repeat(min.unwrap_or(1).max(1))),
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

/// `yeban_edit_notes` 的 `ops` 占位模板：拒绝捏造可执行音符/速度写入，
/// 由 `mark_placeholders` 自动标 `needsReplacement: true`，防止原样重放污染工程。
fn placeholder_ops_argument() -> Value {
    json!([{"kind": "<replace>"}])
}

/// 「没填」与「填了但为空数组」都要视为待补：只判断 key 是否存在会把 `ops:[]`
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
            let known = spec.param(key).is_some()
                || spec
                    .all_params()
                    .into_iter()
                    .any(|p| p.aliases.contains(&key.as_str()));
            if key != crate::tools::IDEMPOTENCY_KEY_PARAM && known {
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
    }
    // An explicitly supplied empty ops array is a legal placement-only call:
    // keep the empty array instead of inventing a placeholder op the
    // caller never wrote (ISS-MYANI8UE-F09772). Only a missing /
    // default-filled ops gets the placeholder template.
    let explicit_empty_ops = matches!(
        arguments.and_then(|args| args.get("ops")),
        Some(Value::Array(items)) if items.is_empty()
    );
    if spec.name == "yeban_edit_notes"
        && !explicit_empty_ops
        && ops_is_unfilled(template.get("ops"))
    {
        template.insert("ops".to_owned(), placeholder_ops_argument());
    }
    template
}

/// 请求层修正模板里单个缺失/错类型参数的填充值。
fn placeholder(spec: &ToolSpec, param: &crate::tools::ParamSpec, domain: &Domain) -> Option<Value> {
    if let Some(values) = param.enum_values
        && let Some(first) = values().into_iter().next()
    {
        return Some(Value::from(first));
    }
    if let Some(project) = domain.active_project() {
        match param.name {
            "trackId" => {
                if spec.name == "yeban_set_macro"
                    && let Some(track) = project
                        .tracks
                        .values()
                        .find(|track| !track.macros.is_empty())
                {
                    return Some(Value::from(track.id.to_canonical_string()));
                }
                // ISS-MXSTTIG9-BC5175 / ISS-MXU18AF5-55504A / ISS-MXVBBAPM-017AA6 / ISS-MY543TEB-7B7BC3 / ISS-MY7EVZ4O-78E03D:
                // Never guess an arbitrary real track (often Master) when trackId is missing/invalid.
                return Some(Value::from("<replace>"));
            }
            "clipId" => {
                // Never guess an arbitrary real clipId; emit explicit placeholder token.
                return Some(Value::from("<replace>"));
            }
            "sceneId" => {
                // ISS-MY59QDLE-A2929C: never guess an arbitrary real sceneId.
                return Some(Value::from("<replace>"));
            }
            _ => {}
        }
    }
    if param.name == "proposalId"
        && let Some(proposal) = domain.open_proposals().into_iter().next()
    {
        return Some(Value::from(proposal.id.to_canonical_string()));
    }
    if param.name == "seed" && param.json_type == "object" {
        return Some(json!({
            "trackCount": 1,
            "clipName": "Seed",
            "notes": [{"pitch": 60, "durationTicks": 480}]
        }));
    }
    if spec.name == "yeban_render_master" && param.name == "targetLufs" {
        return None;
    }
    Some(range_aware_default(spec, param))
}

/// Explicit natural-name synonym table checked before Levenshtein matching.
fn natural_tool_synonym(name: &str, locale: Locale) -> Option<(&'static str, Value, String)> {
    match name {
        "yeban_create_track" | "yeban_add_track" | "create_track" | "add_track" => Some((
            "yeban_edit_notes",
            json!({"ops": [{"kind": "addTrack", "track": {"name": "Track 1", "kind": "Midi"}}]}),
            locale.render(Msg::SynonymUseOpKind, &["yeban_edit_notes", "addTrack"]),
        )),
        "yeban_remove_track" | "yeban_delete_track" | "remove_track" | "delete_track" => Some((
            "yeban_edit_notes",
            json!({"ops": [{"kind": "removeTrack", "trackId": "<replace>"}]}),
            locale.render(Msg::SynonymUseOpKind, &["yeban_edit_notes", "removeTrack"]),
        )),
        "yeban_mute_track" | "mute_track" => Some((
            "yeban_edit_notes",
            json!({"ops": [{"kind": "setTrackMute", "trackId": "<replace>", "muted": true}]}),
            locale.render(Msg::SynonymUseOpKind, &["yeban_edit_notes", "setTrackMute"]),
        )),
        "yeban_solo_track" | "solo_track" => Some((
            "yeban_edit_notes",
            json!({"ops": [{"kind": "setTrackSolo", "trackId": "<replace>", "solo": true}]}),
            locale.render(Msg::SynonymUseOpKind, &["yeban_edit_notes", "setTrackSolo"]),
        )),
        "yeban_add_notes" | "add_notes" => Some((
            "yeban_edit_notes",
            json!({"clipId": "<replace>", "ops": [{"kind": "addNotes", "notes": [{"pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 100}]}]}),
            locale.render(Msg::SynonymUseOpKind, &["yeban_edit_notes", "addNotes"]),
        )),
        "yeban_set_tempo" | "yeban_set_bpm" | "set_tempo" | "set_bpm" => Some((
            "yeban_edit_notes",
            json!({"ops": [{"kind": "setTempo", "bpm": 120}]}),
            locale.render(Msg::SynonymUseOpKind, &["yeban_edit_notes", "setTempo"]),
        )),
        "yeban_get_project" | "yeban_list_tracks" | "get_project" | "list_tracks" => Some((
            "yeban_query_project",
            json!({"fields": ["tracks"]}),
            locale.render(Msg::SynonymQueryProject, &["yeban_query_project"]),
        )),
        "yeban_create_project" | "yeban_new_project" | "create_project" | "new_project" => Some((
            "yeban_open_project",
            json!({"path": "<replace>", "create": true}),
            locale.render(Msg::SynonymOpenCreate, &["yeban_open_project"]),
        )),
        "yeban_export_wav" | "yeban_render_wav" | "export_wav" | "render_wav" => Some((
            "yeban_render_master",
            json!({"path": "<replace>", "format": "wav"}),
            locale.render(Msg::SynonymRenderMaster, &["yeban_render_master"]),
        )),
        "yeban_load_preset" | "load_preset" => Some((
            "yeban_apply_preset",
            json!({"presetId": "<replace>", "trackId": "<replace>"}),
            locale.render(Msg::SynonymApplyPreset, &["yeban_apply_preset"]),
        )),
        _ => None,
    }
}

/// 有真实范围/格式的参数：模板填充值必须落在领域校验内（T-FIX-1102）。
fn range_aware_default(spec: &ToolSpec, param: &crate::tools::ParamSpec) -> Value {
    match (spec.name, param.name) {
        ("yeban_propose_section", "bars") => Value::from(1),
        ("yeban_query_project", "limit") => Value::from(1),
        ("yeban_propose_section", "scale") => Value::from("C minor"),
        ("yeban_ara_bind", "tempoBpm") => Value::from(120),
        ("yeban_ara_bind", "loopIterations") => Value::from(1),
        ("yeban_ara_render", "blockFrames") => Value::from(1024),
        (_, "bpm" | "tempoBpm") => Value::from(120),
        (_, "durationTicks") => Value::from(480),
        (_, "noteLimit" | "clipLimit" | "steps" | "bars") => Value::from(1),
        (_, "frames") => Value::from(4096),
        (_, "sampleRate") => Value::from(48_000),
        (_, "velocity") => Value::from(100),
        _ => match param.json_type {
            "boolean" => Value::Bool(false),
            "integer" | "number" => Value::from(0),
            "array" | "array|null" => json!([]),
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

const MAX_ECHO_CHARS: usize = 128;

fn truncate_echo(text: &str, max_chars: usize) -> std::borrow::Cow<'_, str> {
    if let Some((byte_idx, _)) = text.char_indices().nth(max_chars) {
        std::borrow::Cow::Owned(format!("{}... ({} bytes)", &text[..byte_idx], text.len()))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

fn nearest<'a>(needle: &str, candidates: &'a [&str], limit: usize) -> Vec<&'a str> {
    const MAX_DIST: usize = 4;
    // Fast O(1) bound: no registered tool/param name approaches 256 bytes,
    // so edit distance <= 4 is mathematically impossible for oversized needles.
    if needle.len() > 256 {
        return Vec::new();
    }
    let needle_chars = needle.chars().count();
    let mut scored: Vec<(usize, &str)> = candidates
        .iter()
        .filter(|candidate| needle_chars.abs_diff(candidate.chars().count()) <= MAX_DIST)
        .map(|candidate| (edit_distance(needle, candidate), *candidate))
        .filter(|(distance, _)| *distance <= MAX_DIST)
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
mod oversized_tool_name_tests {
    use super::*;

    #[test]
    fn oversized_unknown_tool_name_is_fast_and_truncated() {
        let huge = "x".repeat(300_000);
        let domain = Domain::new();
        let started = std::time::Instant::now();
        let err = tool_call_error(&ToolCallError::UnknownTool { name: huge }, None, &domain);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "oversized tool name took too long: {:?}",
            started.elapsed()
        );
        let serialized = serde_json::to_string(&err.data).expect("serialize error data");
        assert!(
            serialized.len() < 4096 && err.message.len() < 512,
            "error echo amplified: msg={} data={}",
            err.message.len(),
            serialized.len()
        );
    }
}

#[cfg(test)]
mod error_data_regression_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remove_track_conflict_next_step_extracts_only_remove_track_op() {
        let tool = crate::tools::tool("yeban_edit_notes").expect("tool registered");
        let arguments = json!({
            "ops": [
                {"kind": "removeTrack", "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV"},
                {"kind": "setTempo", "bpm": 90}
            ]
        })
        .as_object()
        .cloned()
        .unwrap();
        let call = ToolCall { tool, arguments };
        let value = json!({
            "status": "error",
            "error": {
                "code": "INVALID_PARAMETER_RANGE",
                "message": "removeTrack must be alone",
                "data": {"reason": "removeTrackTakesNoOtherOps"}
            }
        });
        let enriched = enrich_tool_value(value, &call, &Domain::new());
        let next_ops = enriched["error"]["data"]["nextStep"]["arguments"]["ops"]
            .as_array()
            .expect("nextStep.arguments.ops");
        assert_eq!(next_ops.len(), 1, "{next_ops:?}");
        assert_eq!(next_ops[0]["kind"], "removeTrack");
        assert!(
            enriched["error"]["data"]["nextStep"]["action"]
                .as_str()
                .is_some_and(|action| action.contains("单独")),
            "{enriched}"
        );
    }

    /// ISS-MYAR0XQG-04B791: a rejected setParam lane must never be
    /// "repaired" by substituting TrackVolume (or any other lane)
    /// while keeping the caller's value — literal replay then writes
    /// a parameter nobody asked for. The template must keep the op
    /// shape, mark the lane as a placeholder, and say so.
    #[test]
    fn set_param_rejected_lane_next_step_never_substitutes_track_volume() {
        let tool = crate::tools::tool("yeban_edit_notes").expect("tool registered");
        for (lane, reason, value) in [
            ("SendGain", "staticLaneNotApplicable", json!(-6)),
            ("Macro", "staticLaneNotApplicable", json!(0.5)),
            ("DeviceBypass", "unknownStaticLane", json!(1)),
        ] {
            let arguments = json!({
                "autoMerge": true,
                "ops": [{"kind": "setParam", "lane": lane, "value": value}],
            })
            .as_object()
            .cloned()
            .unwrap();
            let call = ToolCall { tool, arguments };
            let value = json!({
                "status": "error",
                "error": {
                    "code": "INVALID_PARAMETER_RANGE",
                    "message": format!("setParam lane {lane} rejected"),
                    "data": {
                        "field": "lane",
                        "reason": reason,
                        "received": lane,
                        "allowed": ["TrackVolume", "TrackPan", "DeviceParam"],
                        "opIndex": 0,
                    },
                },
            });
            let enriched = enrich_tool_value(value, &call, &Domain::new());
            let next = &enriched["error"]["data"]["nextStep"];
            assert_eq!(next["tool"], json!("yeban_edit_notes"), "{enriched}");
            assert_eq!(
                next["arguments"]["ops"][0]["lane"],
                json!("<replace>"),
                "rejected lane {lane} must become a placeholder, not another lane: {enriched}"
            );
            assert_eq!(next["needsReplacement"], json!(true), "{enriched}");
            assert_eq!(next["placeholders"], json!(["ops[0].lane"]), "{enriched}");
        }
    }

    /// ISS-MYAQNLKO-E17155 (1): an illegal batch `delete.noteId`
    /// (required ULID) must not be dropped as an "optional" field;
    /// the template keeps `noteId` as a marked placeholder at its
    /// batch position and preserves the sibling ops.
    #[test]
    fn batch_delete_invalid_note_id_next_step_keeps_required_placeholder() {
        let tool = crate::tools::tool("yeban_edit_notes").expect("tool registered");
        let arguments = json!({
            "autoMerge": true,
            "ops": [
                {"kind": "add", "note": {"startTick": 1920, "pitch": 68, "durationTicks": 240}},
                {"kind": "delete", "noteId": "NOTEXIST_12345"},
                {"kind": "add", "note": {"startTick": 2160, "pitch": 70, "durationTicks": 240}},
            ],
        })
        .as_object()
        .cloned()
        .unwrap();
        let call = ToolCall { tool, arguments };
        let value = json!({
            "status": "error",
            "error": {
                "code": "INVALID_PARAMETER_RANGE",
                "message": "`noteId` 不是合法 ULID: `NOTEXIST_12345` is not a valid 26-char Crockford Base32 ULID",
                "data": {
                    "field": "noteId",
                    "reason": "invalidUlid",
                    "expected": "26 字符 ULID 字符串",
                    "opIndex": 1,
                },
            },
        });
        let enriched = enrich_tool_value(value, &call, &Domain::new());
        let next = &enriched["error"]["data"]["nextStep"];
        assert_eq!(next["tool"], json!("yeban_edit_notes"), "{enriched}");
        assert_eq!(
            next["arguments"]["ops"][1],
            json!({"kind": "delete", "noteId": "<replace>"}),
            "required noteId must stay as placeholder: {enriched}"
        );
        assert_eq!(
            next["arguments"]["ops"][0]["note"]["pitch"],
            json!(68),
            "sibling ops preserved: {enriched}"
        );
        assert_eq!(next["needsReplacement"], json!(true), "{enriched}");
        assert_eq!(next["placeholders"], json!(["ops[1].noteId"]), "{enriched}");
        let action = next["action"].as_str().expect("action");
        assert!(
            !action.contains("optional") && !action.contains("default applies"),
            "must not claim noteId is optional: {action}"
        );
    }

    /// ISS-MYAQNLKO-E17155 (2): a batch OUT_OF_RANGE pitch must be
    /// clamped at its exact batch position (`ops[1].note.pitch`),
    /// not echoed back illegal with no placeholder guidance. The
    /// sibling add op's pitch must stay untouched.
    #[test]
    fn batch_out_of_range_pitch_next_step_clamps_at_op_index() {
        let tool = crate::tools::tool("yeban_edit_notes").expect("tool registered");
        for (pitch, clamped) in [(999, 127), (-5, 0)] {
            let arguments = json!({
                "autoMerge": true,
                "ops": [
                    {"kind": "add", "note": {"startTick": 1920, "pitch": 68, "durationTicks": 240}},
                    {"kind": "add", "note": {"startTick": 2160, "pitch": pitch, "durationTicks": 240}},
                ],
            })
            .as_object()
            .cloned()
            .unwrap();
            let call = ToolCall { tool, arguments };
            let value = json!({
                "status": "error",
                "error": {
                    "code": "OUT_OF_RANGE",
                    "message": format!("pitch {pitch} out of range"),
                    "data": {
                        "field": "pitch",
                        "path": "pitch",
                        "reason": "pitchOutOfRange",
                        "min": 0,
                        "max": 127,
                        "received": pitch,
                        "opIndex": 1,
                    },
                },
            });
            let enriched = enrich_tool_value(value, &call, &Domain::new());
            let next = &enriched["error"]["data"]["nextStep"];
            assert_eq!(next["tool"], json!("yeban_edit_notes"), "{enriched}");
            assert_eq!(
                next["arguments"]["ops"][1]["note"]["pitch"],
                json!(clamped),
                "pitch {pitch} must clamp to {clamped} at ops[1]: {enriched}"
            );
            assert_eq!(
                next["arguments"]["ops"][0]["note"]["pitch"],
                json!(68),
                "sibling pitch untouched: {enriched}"
            );
            assert_ne!(
                next["needsReplacement"],
                json!(true),
                "clamped template is literal-executable: {enriched}"
            );
        }
    }

    /// ISS-MYAQNLKO-E17155 (3): an idempotencyKey CONFLICT nextStep
    /// must carry the tool and literal-executable arguments (the
    /// conflicting key removed), not an action-only shell.
    #[test]
    fn idempotency_conflict_next_step_carries_tool_and_arguments() {
        let tool = crate::tools::tool("yeban_edit_notes").expect("tool registered");
        let arguments = json!({
            "autoMerge": true,
            "idempotencyKey": "Kc",
            "ops": [{"kind": "add", "note": {"startTick": 0, "pitch": 65, "durationTicks": 240}}],
        })
        .as_object()
        .cloned()
        .unwrap();
        let call = ToolCall { tool, arguments };
        let value = json!({
            "status": "error",
            "error": {
                "code": "CONFLICT",
                "message": "idempotencyKey conflict",
                "data": {
                    "reason": "idempotencyKeyConflict",
                    "tool": "yeban_edit_notes",
                    "idempotencyKey": "Kc",
                    "nextStep": {"action": "换新的 idempotencyKey 重新发起这次调用；不要复用旧 key 改参数"},
                },
            },
        });
        let enriched = enrich_tool_value(value, &call, &Domain::new());
        let next = &enriched["error"]["data"]["nextStep"];
        assert_eq!(next["tool"], json!("yeban_edit_notes"), "{enriched}");
        assert_eq!(
            next["arguments"]["ops"][0]["note"]["pitch"],
            json!(65),
            "{enriched}"
        );
        assert!(
            next["arguments"].get("idempotencyKey").is_none(),
            "conflicting key must not ride along: {enriched}"
        );
        assert_ne!(
            next["needsReplacement"],
            json!(true),
            "keyless template is literal-executable: {enriched}"
        );
    }

    /// ISS-MY9ZFW1Y-BDCE99：transform 越界 nextStep 修正值必须是
    /// 可执行的字符串规格并夹到最近合法边界（tape:4.001→"tape:4"，
    /// 不是数字 0.25；shift:1201→"shift:1200"，不是数字 -1200）。
    #[test]
    fn transform_out_of_range_next_step_clamps_string_spec_to_nearest_bound() {
        let tool = crate::tools::tool("slice_audio").expect("tool registered");
        for (spec, detail, expected) in [
            (
                "tape:4.001",
                "tape 的比值 4.001 越界（合法域 0.25..=4）",
                "tape:4",
            ),
            (
                "tape:0.1",
                "tape 的比值 0.1 越界（合法域 0.25..=4）",
                "tape:0.25",
            ),
            (
                "stretch:5",
                "stretch 的比值 5 越界（合法域 0.25..=4）",
                "stretch:4",
            ),
            (
                "shift:1201",
                "shift 的音分 1201 越界（合法域 -1200..=1200）",
                "shift:1200",
            ),
            (
                "shift:-1201",
                "shift 的音分 -1201 越界（合法域 -1200..=1200）",
                "shift:-1200",
            ),
        ] {
            let arguments = json!({
                "path": "in.wav",
                "outDir": "slices",
                "transform": spec,
                "cuts": [0.5],
            })
            .as_object()
            .cloned()
            .unwrap();
            let call = ToolCall { tool, arguments };
            let value = json!({
                "status": "error",
                "error": {
                    "code": "INVALID_PARAMETER_RANGE",
                    "message": detail,
                    "data": {
                        "reason": "invalidTransform",
                        "parameter": "transform",
                        "expected": "none | tape:<0.25..=4> | shift:<-1200..=1200> | stretch:<0.25..=4>",
                    },
                },
            });
            let enriched = enrich_tool_value(value, &call, &Domain::new());
            let fixed = &enriched["error"]["data"]["nextStep"]["arguments"]["transform"];
            assert_eq!(
                fixed,
                &json!(expected),
                "{spec} 的 nextStep 修正值应为字符串 {expected}，实际 {fixed}：{enriched}"
            );
        }
    }

    #[test]
    fn error_path_holding_argument_value_maps_to_parameter_name() {
        let tool = crate::tools::tool("yeban_render_master").expect("tool registered");
        let arguments = json!({"path": "out.wav"}).as_object().cloned().unwrap();
        let call = ToolCall { tool, arguments };
        let value = json!({
            "status": "error",
            "error": {
                "code": "CONFLICT",
                "message": "target exists",
                "data": {"reason": "exportTargetExists", "path": "out.wav"}
            }
        });
        let enriched = enrich_tool_value(value, &call, &Domain::new());
        let data = &enriched["error"]["data"];
        assert_eq!(data["field"], "path", "{data}");
        assert_eq!(data["received"], "out.wav", "{data}");
    }

    /// ISS-MYADJUAA-81C8A9 / ISS-MYAD4A9H-830EE1: `supportedFormats`
    /// values belong to `format`, never to the boolean `contributions`
    /// field, and changing `format` must move the `path` extension with
    /// it so `nextStep.arguments` replays verbatim.
    #[test]
    fn render_format_next_step_writes_format_and_syncs_path_extension() {
        let tool = crate::tools::tool("yeban_render_master").expect("tool registered");
        for format in ["mp3", "ogg"] {
            let arguments = json!({
                "format": format,
                "path": format!("c.{format}"),
                "overwrite": true,
                "frames": 4800,
                "contributions": true,
            })
            .as_object()
            .cloned()
            .unwrap();
            let call = ToolCall { tool, arguments };
            let value = json!({
                "status": "error",
                "error": {
                    "code": "INVALID_PARAMETER_RANGE",
                    "message": "contributions only supports PCM containers",
                    "data": {
                        "field": "contributions",
                        "reason": "contributionsRequiresPcmContainer",
                        "received": format,
                        "supportedFormats": ["wav", "rf64", "bw64"],
                    },
                },
            });
            let enriched = enrich_tool_value(value, &call, &Domain::new());
            let next = &enriched["error"]["data"]["nextStep"]["arguments"];
            assert_eq!(next["contributions"], json!(true), "{enriched}");
            assert_eq!(next["format"], json!("wav"), "{enriched}");
            assert_eq!(next["path"], json!("c.wav"), "{enriched}");
            assert_eq!(next["frames"], json!(4800), "{enriched}");
        }

        let arguments = json!({
            "format": "flac",
            "path": "out/x.flac",
            "overwrite": true,
            "frames": 15,
        })
        .as_object()
        .cloned()
        .unwrap();
        let call = ToolCall { tool, arguments };
        let value = json!({
            "status": "error",
            "error": {
                "code": "INVALID_PARAMETER_RANGE",
                "message": "flac encode failed",
                "data": {
                    "field": "format",
                    "reason": "losslessEncodeFailed",
                    "received": "flac",
                    "supportedFormats": ["wav", "rf64", "bw64", "mp3", "ogg", "flac"],
                },
            },
        });
        let enriched = enrich_tool_value(value, &call, &Domain::new());
        let next = &enriched["error"]["data"]["nextStep"]["arguments"];
        assert_eq!(next["format"], json!("wav"), "{enriched}");
        assert_eq!(next["path"], json!("out/x.wav"), "{enriched}");
        assert_eq!(next["frames"], json!(15), "{enriched}");
    }
}

#[cfg(test)]
mod open_project_next_step_tests {
    use super::enrich_tool_value;
    use crate::domain::{Domain, execute};
    use crate::tools::ToolCall;
    use serde_json::{Value, json};

    #[test]
    fn failed_open_project_does_not_replay_missing_path() {
        let missing = std::env::temp_dir().join(format!(
            "yeban-open-missing-{}-{}.yeban",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let call = ToolCall {
            tool: crate::tools::tool("yeban_open_project").expect("registered"),
            arguments: json!({ "path": missing.display().to_string() })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        let mut domain = Domain::new();
        let value: Value = execute(&mut domain, &call).expect("domain error response");
        assert_eq!(value["status"], "error", "{value}");
        let enriched = enrich_tool_value(value, &call, &domain);
        let next = &enriched["error"]["data"]["nextStep"];
        assert_eq!(next["needsReplacement"], true, "{enriched}");
        assert!(
            next.get("arguments").is_none(),
            "不得把不存在路径原样塞回 nextStep.arguments: {enriched}"
        );
    }
}

#[cfg(test)]
mod bounded_batch_echo_tests {
    use super::normalize_error_data;
    use serde_json::{Map, Value, json};

    /// ISS-MY9V0SHP-D1DCC0：批量 placementIds 错误的
    /// `nextStep.arguments` 不得原样回显整批 id（5000 项曾膨胀到
    /// 302KB）；超限参数换披露摘要，响应有界。
    #[test]
    fn next_step_arguments_do_not_echo_whole_batch() {
        let ids: Vec<Value> = (0..5000)
            .map(|_| Value::from("118QNF23PK7M2QDKESZ90C75W0"))
            .collect();
        let mut data = Map::new();
        data.insert(
            "nextStep".to_owned(),
            json!({
                "action": "修正后重试",
                "tool": "yeban_edit_notes",
                "arguments": {
                    "ops": [],
                    "placement": { "kind": "move", "placementIds": ids, "deltaTick": 480 },
                    "autoMerge": true
                }
            }),
        );
        normalize_error_data(&mut data);
        let serialized = Value::Object(data.clone()).to_string();
        assert!(
            serialized.len() < 4096,
            "错误响应必须有界，实际 {} 字符",
            serialized.len()
        );
        let placement = &data["nextStep"]["arguments"]["placement"];
        assert_eq!(placement["truncated"], json!(true));
        assert_eq!(data["nextStep"]["needsReplacement"], json!(true));
    }

    #[test]
    fn t20270101_error_disclosure_follows_locale() {
        use super::{enrich_tool_value, tool_call_error};
        use crate::domain::Domain;
        use crate::locale::Locale;
        use crate::tools::{ToolCall, ToolCallError};
        // T-FIX-2020902: recovery-generated expected/nextStep.action must
        // come from the locale catalog, not hardcoded English.
        let tool = crate::tools::tool("yeban_edit_notes").expect("tool registered");
        let call = ToolCall {
            tool,
            arguments: Map::new(),
        };
        let value = json!({
            "status": "error",
            "error": {"code": "OUT_OF_RANGE", "message": "x", "data": {}}
        });
        let zh = enrich_tool_value(value.clone(), &call, &Domain::new());
        assert_eq!(
            zh["error"]["data"]["expected"],
            json!("允许区间内的值"),
            "{zh}"
        );
        let mut en_domain = Domain::new();
        en_domain.set_locale(Locale::EnUs);
        let en = enrich_tool_value(value, &call, &en_domain);
        assert_eq!(
            en["error"]["data"]["expected"],
            json!("a value within the allowed range"),
            "{en}"
        );
        // Unknown-tool synonym action + expected in zh.
        let err = tool_call_error(
            &ToolCallError::UnknownTool {
                name: "yeban_create_track".to_owned(),
            },
            None,
            &Domain::new(),
        );
        let data = err.data.expect("error data");
        assert_eq!(
            data["expected"],
            json!("已注册 yeban_* 工具名之一"),
            "{data}"
        );
        let action = data["nextStep"]["action"].as_str().expect("action");
        assert!(action.contains("用 yeban_edit_notes"), "{action}");
        // Frozen nextStep action in zh.
        let frozen = json!({
            "status": "error",
            "error": {
                "code": "CONFLICT",
                "message": "x",
                "data": {"reason": "alreadyFrozen"}
            }
        });
        let enriched = enrich_tool_value(frozen, &call, &Domain::new());
        let action = enriched["error"]["data"]["nextStep"]["action"]
            .as_str()
            .expect("frozen action");
        assert!(action.contains("已冻结"), "{action}");
    }
}
