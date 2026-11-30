//! T-FIX-2003011 判据：`error.data` 形状与取值语义**统一契约**。
//!
//! 上游 T-FIX-2002325 只读核查报告点出 5 处不一致：nextStep ≥4 种形状、
//! location 混用 field/path、retryable/stateChanged 恒 false、candidates 两种
//! 元素形态、两条错误通道并存。本判据钉住收敛后的**唯一口径**：
//!
//! - `candidates[]` 元素统一为对象 `{id, name?}`（不再有裸字符串元素）；
//! - `nextStep` 统一为含 `action: string` 的对象；
//! - `location` 统一：一旦有 field/path，两者必同值双写；
//! - `retryable`/`stateChanged` 为 boolean 且按真实语义取值；
//! - 两条错误通道（JSON-RPC error 与带内 ToolResponse.error）都遵守同一形状。
//!
//! # 红对照
//! 修复前：请求层 `unknownTool` / `unknownParam` 的 candidates 是裸字符串数组，
//! `next_step_with_arguments` 产出的 nextStep 无 `action` ⇒ 下列判据**失败**。
//! 修复后全绿。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::jsonrpc::ErrorObject;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

fn call_raw(
    dispatcher: &mut Dispatcher,
    auth: &str,
    params: Value,
) -> (u16, Result<Value, ErrorObject>) {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": params
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    match (response.result, response.error) {
        (Some(result), None) => (outcome.http_status, Ok(result)),
        (None, Some(error)) => (outcome.http_status, Err(error)),
        other => panic!("result 与 error 必须恰好一个: {other:?}"),
    }
}

/// 请求层未知工具 → JSON-RPC error（通道 A）。
fn unknown_tool_data() -> Value {
    let (mut dispatcher, auth) = dispatcher();
    let (_status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        json!({"name": "yeban_query_projet", "arguments": {}}),
    );
    let error = outcome.expect_err("未知工具走 JSON-RPC 错误通道");
    error.data.expect("必须带 error.data")
}

/// 参数名错误 → 请求层 JSON-RPC error，candidates 是参数名近邻（字符串形态）。
fn unknown_param_data() -> Value {
    let scratch_dir = std::env::temp_dir().join(format!(
        "yeban-mcp-edc-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&scratch_dir).expect("建临时目录");
    let project = yeban_model::samples::filled_project();
    let history = serde_json::to_vec(&yeban_model::CommitGraph::new()).expect("空图谱");
    let assets: std::collections::BTreeMap<_, _> = yeban_model::samples::filled_project_assets()
        .into_iter()
        .collect();
    let bytes = yeban_model::container::write_project_container(&project, &history, &assets)
        .expect("写真容器");
    let path = scratch_dir.join("demo.yeban");
    fs::write(&path, bytes).expect("写容器");

    let (mut dispatcher, auth) = dispatcher();
    // 先 open。
    let open_line = json!({
        "jsonrpc": "2.0", "id": "t", "method": "tools/call",
        "params": {"name": "yeban_open_project", "arguments": {"path": path.display().to_string()}}
    })
    .to_string();
    let _ = dispatcher.handle_line(Channel::Http, Some(&auth), &open_line);

    // propose_section 传裸 seed（unknownParam）→ 请求层 JSON-RPC error，
    // candidates 是参数名近邻（字符串形态，修复前应被判据判红）。
    let (_status, outcome) = call_raw(
        &mut dispatcher,
        &auth,
        json!({
            "name": "yeban_propose_section",
            "arguments": {
                "sectionName": "Seed semantics",
                "stylePreset": "pop",
                "bars": 2,
                "materialSource": "theory",
                "seed": 1074
            }
        }),
    );
    let error = outcome.expect_err("propose_section 不接受裸 seed");
    let data = error.data.expect("必须带 error.data");
    let _ = std::fs::remove_dir_all(&scratch_dir);
    data
}

/// 统一判据：candidates 元素必须是对象且含非空字符串 id。
fn assert_candidates_are_uniform_objects(data: &Value, tag: &str) {
    let candidates = data
        .get("candidates")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("{tag}: 缺 candidates: {data}"));
    assert!(!candidates.is_empty(), "{tag}: candidates 不得为空: {data}");
    for candidate in candidates {
        assert!(
            candidate.is_object(),
            "{tag}: candidates 元素必须是对象 {{id,...}}，不得是裸字符串: {candidate} (in {data})"
        );
        assert!(
            candidate
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty()),
            "{tag}: candidates 元素必须有非空字符串 id: {candidate}"
        );
    }
}

/// 统一判据：nextStep 必须是含 action:string 的对象。
fn assert_next_step_uniform(data: &Value, tag: &str) {
    let next = data
        .get("nextStep")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("{tag}: nextStep 必须是对象: {data}"));
    assert!(
        next.get("action")
            .and_then(Value::as_str)
            .is_some_and(|a| !a.is_empty()),
        "{tag}: nextStep 必须含非空 action:string（统一一种形状）: {:?}",
        next
    );
}

/// 统一判据：location 一旦出现就 field/path 双写同值。
fn assert_location_uniform(data: &Value, tag: &str) {
    let field = data.get("field").and_then(Value::as_str);
    let path = data.get("path").and_then(Value::as_str);
    match (field, path) {
        (Some(f), Some(p)) => assert_eq!(f, p, "{tag}: field/path 必须同值: {data}"),
        (Some(_), None) | (None, Some(_)) => {
            panic!("{tag}: field/path 必须成对出现（统一口径）: {data}")
        }
        (None, None) => {}
    }
}

#[test]
fn channel_a_unknown_tool_error_data_is_uniform() {
    let data = unknown_tool_data();
    assert_candidates_are_uniform_objects(&data, "unknownTool/JSON-RPC");
    assert_next_step_uniform(&data, "unknownTool/JSON-RPC");
    assert_location_uniform(&data, "unknownTool/JSON-RPC");
    assert!(data.get("retryable").and_then(Value::as_bool).is_some());
    assert!(data.get("stateChanged").and_then(Value::as_bool).is_some());
}

#[test]
fn unknown_param_error_data_is_uniform() {
    let data = unknown_param_data();
    assert_candidates_are_uniform_objects(&data, "unknownParam/JSON-RPC");
    assert_next_step_uniform(&data, "unknownParam/JSON-RPC");
    assert_location_uniform(&data, "unknownParam/JSON-RPC");
    assert!(data.get("retryable").and_then(Value::as_bool).is_some());
    assert!(data.get("stateChanged").and_then(Value::as_bool).is_some());
}

#[test]
fn error_data_schema_is_registered_in_the_contract() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let schema = fs::read_to_string(manifest.join("../../schemas/mcp-tools.schema.json"))
        .expect("读 schema");
    assert!(
        schema.contains("\"RecoveryErrorData\""),
        "schema 必须登记 error.data 的形状定义 RecoveryErrorData"
    );
    for key in [
        "nextStep",
        "location",
        "candidates",
        "retryable",
        "stateChanged",
    ] {
        assert!(
            schema.contains(key),
            "RecoveryErrorData 必须钉住 {key} 的形状/取值语义"
        );
    }
}
