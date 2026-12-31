//! 规范样本导出（跨语言契约对账的**非测试**入口）[MUST-GATE-010, TEST-SPEC-005, MCP-TOOL-001..010]。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::dispatch::Dispatcher;
use crate::security::Channel;
use crate::tools::{ErrorCode, ParamSpec, TOOLS, ToolSpec};

/// 默认样本目录名（相对工作区 `target/`）。
pub const SAMPLES_DIR_NAME: &str = yeban_model::samples::SAMPLES_DIR_NAME;

/// 文件名前缀（决定用哪份 schema）。
pub const FILE_PREFIX: &str = "mcp-tools";

/// 注册表样本文件名。
pub const REGISTRY_FILE: &str = "mcp-tools.registry.meta.json";

/// 错误码样本文件名。
pub const ERROR_CODES_FILE: &str = "mcp-tools.error-codes.meta.json";

/// `ToolCall` 样本的文件名前缀。
pub const CALL_FILE_PREFIX: &str = "mcp-tools.call.";

/// **`ToolResponse` 契约实例**样本：真实管线产出的 `dryRun` 结果。
pub const RESPONSE_DRY_RUN_FILE: &str = "mcp-tools.response.dry-run.json";

/// **`ReplayedToolResponse` 契约实例**样本：真实管线产出的幂等重放信封。
pub const RESPONSE_REPLAYED_FILE: &str = "mcp-tools.response.replayed.json";

/// 样本导出失败。
#[derive(Debug, thiserror::Error)]
pub enum SampleExportError {
    /// 文件系统错误。
    #[error("写入样本失败: {0}")]
    Io(#[from] std::io::Error),
    /// JSON 序列化错误。
    #[error("序列化样本失败: {0}")]
    Serialize(#[from] serde_json::Error),
    /// 样本自身不满足契约（写盘前的 Rust 侧自检）。
    #[error("样本 `{file}` 未通过契约自检: {detail}")]
    InvalidSample {
        /// 文件名。
        file: String,
        /// 人话说明。
        detail: String,
    },
}

/// `<tool>` 的 `ToolCall` 样本文件名。
#[must_use]
pub fn call_file(tool_name: &str) -> String {
    format!("{CALL_FILE_PREFIX}{tool_name}.json")
}

/// 全部样本文件名（顺序固定，逐字节稳定）。
#[must_use]
pub fn sample_file_names() -> Vec<String> {
    let mut names = vec![
        REGISTRY_FILE.to_owned(),
        ERROR_CODES_FILE.to_owned(),
        RESPONSE_DRY_RUN_FILE.to_owned(),
        RESPONSE_REPLAYED_FILE.to_owned(),
    ];
    names.extend(TOOLS.iter().map(|spec| call_file(spec.name)));
    names
}

/// 注册表样本：工具名集合 / 参数 / 作用域 / 副作用 / 错误码的机器可读快照。
#[must_use]
pub fn registry_sample() -> Value {
    let mut root = Map::new();
    root.insert("count".to_owned(), Value::from(TOOLS.len()));
    root.insert(
        "dryRunParam".to_owned(),
        Value::from(crate::tools::DRY_RUN_PARAM),
    );
    root.insert(
        "idempotencyKeyParam".to_owned(),
        Value::from(crate::tools::IDEMPOTENCY_KEY_PARAM),
    );
    root.insert(
        "tools".to_owned(),
        Value::Array(
            TOOLS
                .iter()
                .map(|spec| {
                    let mut tool = Map::new();
                    tool.insert("specId".to_owned(), Value::from(spec.spec_id));
                    tool.insert("name".to_owned(), Value::from(spec.name));
                    tool.insert("requiredScope".to_owned(), Value::from(spec.scope.as_str()));
                    tool.insert(
                        "sideEffect".to_owned(),
                        Value::from(spec.side_effect.as_str()),
                    );
                    tool.insert(
                        "sideEffecting".to_owned(),
                        Value::from(spec.side_effect.is_side_effecting()),
                    );
                    tool.insert(
                        "supportsDryRun".to_owned(),
                        Value::from(spec.param(crate::tools::DRY_RUN_PARAM).is_some()),
                    );
                    tool.insert(
                        "supportsIdempotencyKey".to_owned(),
                        Value::from(spec.param(crate::tools::IDEMPOTENCY_KEY_PARAM).is_some()),
                    );
                    tool.insert(
                        "params".to_owned(),
                        Value::Array(spec.all_params().into_iter().map(param_value).collect()),
                    );
                    tool.insert(
                        "errorCodes".to_owned(),
                        Value::Array(
                            spec.errors
                                .iter()
                                .map(|code| Value::from(code.as_str()))
                                .collect(),
                        ),
                    );
                    Value::Object(tool)
                })
                .collect(),
        ),
    );
    Value::Object(root)
}

/// 一个参数的样本形状。
fn param_value(param: &ParamSpec) -> Value {
    let mut map = Map::new();
    map.insert("name".to_owned(), Value::from(param.name));
    map.insert("type".to_owned(), Value::from(param.json_type));
    map.insert("required".to_owned(), Value::from(param.required));
    Value::Object(map)
}

/// 错误码样本：契约联集（20）/ 规范表格（16）/ schema 原有（4）/ 实现级（1）。
#[must_use]
pub fn error_codes_sample() -> Value {
    let schema_only: Vec<Value> = ErrorCode::SCHEMA_ONLY
        .iter()
        .map(|code| Value::from(code.as_str()))
        .collect();
    let implementation_only: Vec<Value> = ErrorCode::ALL
        .iter()
        .filter(|code| !code.is_schema_contract() && !code.is_documented_tool_code())
        .map(|code| Value::from(code.as_str()))
        .collect();
    let mut root = Map::new();
    root.insert(
        "schemaContractEnum".to_owned(),
        Value::Array(
            ErrorCode::SCHEMA_CONTRACT
                .iter()
                .map(|code| Value::from(code.as_str()))
                .collect(),
        ),
    );
    root.insert(
        "documentedToolCodes".to_owned(),
        Value::Array(
            ErrorCode::DOCUMENTED_TOOL_CODES
                .iter()
                .map(|code| Value::from(code.as_str()))
                .collect(),
        ),
    );
    root.insert("schemaOnlyCodes".to_owned(), Value::Array(schema_only));
    root.insert(
        "implementationOnly".to_owned(),
        Value::Array(implementation_only),
    );
    root.insert(
        "all".to_owned(),
        Value::Array(
            ErrorCode::ALL
                .iter()
                .map(|code| Value::from(code.as_str()))
                .collect(),
        ),
    );
    Value::Object(root)
}

/// **真实管线**产出的 `ToolResponse`（`yeban_query_project` 的 `dryRun` 结果）。
#[must_use]
pub fn dry_run_response_sample() -> Value {
    let (mut dispatcher, authorization) = sample_dispatcher();
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": "sample-dry-run",
        "method": "tools/call",
        "params": {
            "name": "yeban_query_project",
            "arguments": {
                "limit": 3,
                "offset": 0,
                "fields": ["title", "bpm", "tracks.name"],
                "dryRun": true
            }
        }
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&authorization), &line);
    let response = outcome.response.expect("dryRun 调用必须产生响应");
    response.result.expect("dryRun 必须成功并返回 ToolResponse")
}

/// 一份**确定性的**样本会话：规范工程 + 全作用域 + 时钟钉在 0。
fn sample_dispatcher() -> (Dispatcher, String) {
    use crate::security::{BearerToken, RunMode, ScopeSet};

    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(0);
    dispatcher
        .domain_mut()
        .open_in_memory(
            PathBuf::from("/tmp/yeban-sample/demo.yeban"),
            yeban_model::samples::filled_project(),
            true,
        )
        .expect("规范样本工程必须通过结构校验");
    (dispatcher, authorization)
}

/// **`ReplayedToolResponse` 契约实例**样本：真实管线产出的幂等重放信封。
#[must_use]
pub fn replay_response_sample() -> Value {
    use crate::security::{BearerToken, RunMode, ScopeSet};

    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(0);
    dispatcher
        .domain_mut()
        .open_in_memory(
            PathBuf::from("/tmp/yeban-sample/demo.yeban"),
            yeban_model::samples::filled_project(),
            false,
        )
        .expect("规范样本工程必须通过结构校验");
    let call = |id: &str| {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": "yeban_propose_section",
                "arguments": {
                    "sectionName": "Sample Replayed",
                    "stylePreset": "pop",
                    "bars": 2,
                    "idempotencyKey": "sample-replayed"
                }
            }
        })
        .to_string()
    };
    let first = dispatcher.handle_line(
        Channel::Http,
        Some(&authorization),
        &call("sample-replayed"),
    );
    let first = first.response.expect("首次调用必须产生响应");
    let first_result = first.result.expect("首次调用必须返回裸 ToolResponse");
    assert!(
        first_result.get("status").is_some() && first_result.get("replayed").is_none(),
        "首次调用必须是裸 ToolResponse"
    );
    let second = dispatcher.handle_line(
        Channel::Http,
        Some(&authorization),
        &call("sample-replayed"),
    );
    assert_eq!(dispatcher.replayed(), 1, "第二次必须真的命中幂等缓存");
    let second = second.response.expect("重放调用必须产生响应");
    let envelope = second.result.expect("重放必须成功并返回信封");
    assert_eq!(
        envelope["response"]["result"], first_result,
        "重放的主体必须与首次逐字节相同 (信封里只有 id 换成当前请求)"
    );
    envelope
}

/// `ToolResponse` **契约实例**的 Rust 侧自检。
pub fn check_tool_response_instance(file: &str, sample: &Value) -> Result<(), SampleExportError> {
    let invalid = |detail: String| SampleExportError::InvalidSample {
        file: file.to_owned(),
        detail,
    };
    let object = sample
        .as_object()
        .ok_or_else(|| invalid("ToolResponse 必须是 JSON 对象".to_owned()))?;
    match object.get("status").and_then(Value::as_str) {
        Some("success") | Some("error") => {}
        Some(other) => return Err(invalid(format!("`status` 只能是 success/error: {other}"))),
        None => return Err(invalid("缺少字符串 `status`".to_owned())),
    }
    if let Some(data) = object.get("data")
        && !data.is_object()
    {
        return Err(invalid("`data` 必须是对象".to_owned()));
    }
    if let Some(error) = object.get("error") {
        let code = error
            .get("code")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("`error.code` 必须是字符串".to_owned()))?;
        if error.get("message").and_then(Value::as_str).is_none() {
            return Err(invalid("`error.message` 是契约必填项".to_owned()));
        }
        let known = ErrorCode::SCHEMA_CONTRACT
            .iter()
            .any(|known| known.as_str() == code);
        if !known {
            return Err(invalid(format!(
                "`error.code` `{code}` 不在契约 enum 里 (NOT_IMPLEMENTED 属于 JSON-RPC 层, 不许混进来)"
            )));
        }
    }
    Ok(())
}

/// `ReplayedToolResponse` **契约实例**的 Rust 侧自检。
pub fn check_replayed_response_instance(
    file: &str,
    sample: &Value,
) -> Result<(), SampleExportError> {
    let invalid = |detail: String| SampleExportError::InvalidSample {
        file: file.to_owned(),
        detail,
    };
    let object = sample
        .as_object()
        .ok_or_else(|| invalid("ReplayedToolResponse 必须是 JSON 对象".to_owned()))?;
    if object.get("replayed") != Some(&Value::Bool(true)) {
        return Err(invalid(
            "`replayed` 必须**恰好**是 `true` —— 裸 `ToolResponse` 不是重放信封".to_owned(),
        ));
    }
    let response = object
        .get("response")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("`response` 必须是对象 (完整 JSON-RPC 响应)".to_owned()))?;
    if response.get("jsonrpc") != Some(&Value::from("2.0")) {
        return Err(invalid(
            "`response.jsonrpc` 必须恰好是 `\"2.0\"`".to_owned(),
        ));
    }
    match response.get("id") {
        Some(Value::Number(number)) if number.is_i64() => {}
        Some(Value::String(_) | Value::Null) => {}
        _ => {
            return Err(invalid(
                "`response.id` 必须是整数 / 字符串 / null".to_owned(),
            ));
        }
    }
    let has_result = response.contains_key("result");
    let has_error = response.contains_key("error");
    if has_result == has_error {
        return Err(invalid(
            "`response` 必须恰好有 `result` 或 `error` 之一".to_owned(),
        ));
    }
    if let Some(result) = response.get("result") {
        let inner = format!("{file}#response.result");
        check_tool_response_instance(&inner, result)?;
        // T-FIX-2020698: the envelope top level must mirror the first
        // result's structured receipt, so a client that lost the first
        // response can read status/data (proposalId, nextStep) directly
        // instead of digging into `response.result`.
        for key in ["status", "isError", "data"] {
            if let Some(expected) = result.get(key)
                && object.get(key) != Some(expected)
            {
                return Err(invalid(format!(
                    "顶层 `{key}` 必须镜像 `response.result.{key}` (重放结构化回执)"
                )));
            }
        }
    }
    if let Some(error) = response.get("error") {
        if !error.get("code").is_some_and(Value::is_i64) {
            return Err(invalid("`response.error.code` 必须是整数".to_owned()));
        }
        if error.get("message").and_then(Value::as_str).is_none() {
            return Err(invalid("`response.error.message` 必须是字符串".to_owned()));
        }
    }
    Ok(())
}

/// 一个工具的规范 `ToolCall` 样本（含全部必填实参 + 两个公共参数）。
#[must_use]
pub fn call_sample(spec: &ToolSpec) -> Value {
    let mut arguments = Map::new();
    for param in spec.all_params() {
        if param.required {
            arguments.insert(param.name.to_owned(), fixture_argument(spec.name, param));
        }
    }
    arguments.insert(crate::tools::DRY_RUN_PARAM.to_owned(), Value::from(true));
    arguments.insert(
        crate::tools::IDEMPOTENCY_KEY_PARAM.to_owned(),
        Value::from(format!("sample-{}", spec.name)),
    );
    let mut root = Map::new();
    root.insert("name".to_owned(), Value::from(spec.name));
    root.insert("arguments".to_owned(), Value::Object(arguments));
    Value::Object(root)
}

/// 参数的确定性夹具值（样本必须逐字节稳定，因此不用随机值）。
fn fixture_argument(tool_name: &str, param: &ParamSpec) -> Value {
    match param.name {
        "scale" if tool_name == "yeban_correct_pitch" => Value::from("minor"),
        "path" => Value::from("~/Music/yeban/demo.yeban"),
        "format" => Value::from("wav"),
        "sampleRate" => Value::from(48_000),
        "bars" => Value::from(8),
        "limit" => Value::from(16),
        "offset" => Value::from(0),
        "macroIndex" => Value::from(0),
        "sectionName" => Value::from("Chorus"),
        "stylePreset" => Value::from("orchestral_film_score"),
        "scale" => Value::from("C minor"),
        "commitMessage" => Value::from("AI 提案: 副歌加一层八度"),
        "reason" => Value::from("织体过密"),
        "fields" => Value::Array(vec![Value::from("tracks"), Value::from("sections")]),
        "ops" => Value::Array(vec![serde_json::json!({
            "kind": "delete",
            "noteId": "01J8ZQ00000000000000000001",
        })]),
        "value" => Value::from(0.5),
        "lane" => Value::from("TrackVolume"),
        "name" => Value::from("AI 导入的底鼓"),
        "ticks" => Value::Array(vec![Value::from(0), Value::from(960)]),
        "gainDb" => Value::from(-1.5),
        "slotIndex" | "paramIndex" => Value::from(0),
        "point" => serde_json::json!({"tick": 0, "value": -6.0, "curve": "Linear"}),
        "instrumentId" => Value::from(1),
        "outDir" => Value::from("~/Music/yeban/stems"),
        other if other.ends_with("Id") => Value::from("01J8ZQ00000000000000000001"),
        _ => match param.json_type {
            "string" => Value::from("01J8ZQ00000000000000000001"),
            "integer" => Value::from(1),
            "number" => Value::from(1.0),
            "boolean" => Value::from(true),
            "array" | "array|null" => Value::Array(Vec::new()),
            _ => Value::Object(Map::new()),
        },
    }
}

/// 默认样本目录：`<repo>/target/schema-samples`。
#[must_use]
pub fn default_out_dir() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
        || manifest_dir.join("..").join("..").join("target"),
        PathBuf::from,
    );
    samples_dir_under(&target)
}

/// 把样本目录挂到给定的 Cargo target 目录下。
fn samples_dir_under(target: &Path) -> PathBuf {
    target.join(SAMPLES_DIR_NAME)
}

/// 把全部样本写到 `out_dir`，返回实际写出的路径（顺序固定；份数由 `TOOLS` 派生）。
pub fn export_all(out_dir: &Path) -> Result<Vec<PathBuf>, SampleExportError> {
    std::fs::create_dir_all(out_dir)?;
    let mut written = Vec::new();

    let registry = registry_sample();
    check_document_sample(REGISTRY_FILE, &registry)?;
    written.push(write_json(out_dir, REGISTRY_FILE, &registry)?);
    let error_codes = error_codes_sample();
    check_document_sample(ERROR_CODES_FILE, &error_codes)?;
    written.push(write_json(out_dir, ERROR_CODES_FILE, &error_codes)?);
    let response = dry_run_response_sample();
    check_tool_response_instance(RESPONSE_DRY_RUN_FILE, &response)?;
    written.push(write_json(out_dir, RESPONSE_DRY_RUN_FILE, &response)?);
    let replay = replay_response_sample();
    check_replayed_response_instance(RESPONSE_REPLAYED_FILE, &replay)?;
    written.push(write_json(out_dir, RESPONSE_REPLAYED_FILE, &replay)?);
    for spec in &TOOLS {
        let file = call_file(spec.name);
        let sample = call_sample(spec);
        check_sample(&file, &sample)?;
        written.push(write_json(out_dir, &file, &sample)?);
    }
    Ok(written)
}

/// 写到 [`default_out_dir`]。
pub fn export_to_default_dir() -> Result<Vec<PathBuf>, SampleExportError> {
    export_all(&default_out_dir())
}

/// `ToolCall` 样本的 Rust 侧自检：形状必须与 `definitions.ToolCall` 一致。
pub fn check_sample(file: &str, sample: &Value) -> Result<(), SampleExportError> {
    let invalid = |detail: String| SampleExportError::InvalidSample {
        file: file.to_owned(),
        detail,
    };
    let object = sample
        .as_object()
        .ok_or_else(|| invalid("样本必须是 JSON 对象".to_owned()))?;
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("缺少字符串 `name`".to_owned()))?;
    if crate::tools::tool(name).is_none() {
        return Err(invalid(format!("`{name}` 不在注册表里")));
    }
    let arguments = object
        .get("arguments")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("缺少对象 `arguments`".to_owned()))?;
    for key in [
        crate::tools::DRY_RUN_PARAM,
        crate::tools::IDEMPOTENCY_KEY_PARAM,
    ] {
        if !arguments.contains_key(key) {
            return Err(invalid(format!("`arguments` 缺少契约要求的 `{key}`")));
        }
    }
    Ok(())
}

/// **文档样本**的 Rust 侧自检。
pub fn check_document_sample(file: &str, sample: &Value) -> Result<(), SampleExportError> {
    let invalid = |detail: String| SampleExportError::InvalidSample {
        file: file.to_owned(),
        detail,
    };
    let object = sample
        .as_object()
        .ok_or_else(|| invalid("文档样本必须是 JSON 对象".to_owned()))?;
    for key in ["name", "arguments", "status"] {
        if object.contains_key(key) {
            return Err(invalid(format!(
                "文档样本顶层出现了契约实例的判别键 `{key}`: \
                 要么它是实例(请去掉 .meta.), 要么它不该有这个名字"
            )));
        }
    }
    Ok(())
}

/// 以"美化 JSON + 结尾换行"写出一个样本。
fn write_json(out_dir: &Path, file: &str, value: &Value) -> Result<PathBuf, SampleExportError> {
    let mut json = serde_json::to_string_pretty(value)?;
    json.push('\n');
    let path = out_dir.join(file);
    std::fs::write(&path, json)?;
    Ok(path)
}
