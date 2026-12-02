//! T-FIX-1916：`yeban_open_project` / `yeban_query_project` 的
//! `outputSchema` 与标准 `structuredContent` 的验收判据。
//!
//! 旧行为：`structuredContent` 只是 `data` 的紧凑标量投影；只读标准字段的
//! MCP 客户端拿不到 `path` / `projectDigest`，也拿不到 `entities` / `page`。
//! 新契约：这两个探索型工具的 `structuredContent` = 完整 `data`；
//! `query_project` 的 `page` 是显式分页契约（不是把整个工程塞进单页）。
//!
//! 判据：
//! ① `tools/list` 为两个工具广播 `outputSchema`；
//! ② `yeban_open_project` 的 `structuredContent` 逐字等于 `data`，含 path/digest；
//! ③ `yeban_query_project` 的 `structuredContent` 逐字等于 `data`，含 entities/page；
//! ④ 两份 schema 分别能通过真实响应的 `validate`（open 有 alreadyOpen 短形状；
//!    query 用 `validate_complete`，因为 project/entities/page 恒发）。

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::{output_schema, tools};

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t-fix-1916",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    assert!(
        response.error.is_none(),
        "{name} 不该有 JSON-RPC 层错误: {:?}",
        response.error
    );
    response.result.expect("必须有 result")
}

fn unique_path() -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("时钟")
        .as_nanos();
    std::env::temp_dir().join(format!("t-fix-1916-{}-{now}.yeban", std::process::id()))
}

#[test]
fn open_and_query_publish_schema_and_carry_the_whole_data_in_structured_content() {
    let catalog = tools::catalog();
    let descriptors = catalog["tools"].as_array().expect("tools 必须是数组");
    for name in ["yeban_open_project", "yeban_query_project"] {
        let descriptor = descriptors
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("{name} 必须在 tools/list 里"));
        assert!(
            !descriptor["outputSchema"].is_null(),
            "{name} 必须广播 outputSchema"
        );
        assert!(
            output_schema::COVERED_TOOLS.contains(&name),
            "{name} 必须在广播面清单里"
        );
    }

    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    let path = unique_path();

    // ② 首次打开：`create:true` 不依赖外部夹具。
    let open = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": path.display().to_string(), "create": true}),
    );
    assert_eq!(open["status"], "success", "{open}");
    assert_eq!(
        open["structuredContent"], open["data"],
        "open 的 structuredContent 必须是完整 data: {open}"
    );
    assert!(
        open["structuredContent"]["path"].as_str().is_some(),
        "标准字段必须能直接读到 path: {open}"
    );
    assert!(
        open["structuredContent"]["projectDigest"]
            .as_str()
            .is_some(),
        "标准字段必须能直接读到 projectDigest: {open}"
    );
    assert!(
        open["structuredContent"]["project"].is_object(),
        "标准字段必须能直接读到 project 摘要: {open}"
    );
    let open_schema = output_schema::for_tool("yeban_open_project").expect("open schema");
    output_schema::validate(&open_schema, &open["data"])
        .unwrap_or_else(|violation| panic!("open 首次形状违反 schema: {violation}\n{open}"));

    // ②b 同路径再打开 = `alreadyOpen` 短形状；同一份 schema 仍必须成立。
    let already = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": path.display().to_string()}),
    );
    assert_eq!(already["status"], "success", "{already}");
    assert_eq!(already["data"]["alreadyOpen"], true, "{already}");
    assert_eq!(already["structuredContent"], already["data"], "{already}");
    output_schema::validate(&open_schema, &already["data"]).unwrap_or_else(|violation| {
        panic!("open alreadyOpen 形状违反 schema: {violation}\n{already}")
    });

    // ③ query：实体索引与分页契约都必须只读 structuredContent 就能拿到。
    let query = call(&mut dispatcher, &auth, "yeban_query_project", json!({}));
    assert_eq!(query["status"], "success", "{query}");
    assert_eq!(
        query["structuredContent"], query["data"],
        "query 的 structuredContent 必须是完整 data: {query}"
    );
    assert!(
        query["structuredContent"]["entities"].is_array(),
        "标准字段必须能直接读到 entities: {query}"
    );
    assert!(
        query["structuredContent"]["page"].is_object(),
        "标准字段必须能直接读到 page: {query}"
    );
    let query_schema = output_schema::for_tool("yeban_query_project").expect("query schema");
    output_schema::validate_complete(&query_schema, &query["data"])
        .unwrap_or_else(|violation| panic!("query 响应违反 schema: {violation}\n{query}"));

    // 清掉打开的临时工程（及锁）；失败也不掩盖上面的断言。
    drop(dispatcher);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("yeban.lock"));
}
