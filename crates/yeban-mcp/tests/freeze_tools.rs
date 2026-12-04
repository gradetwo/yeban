//! 冻结 S4：MCP `yeban_freeze_track` / `yeban_unfreeze_track` 三条路径。
//!
//! | 判据 | 量 |
//! | :--- | :--- |
//! | 冻结 | `TrackV3::is_frozen()` 由 false 变 true（落工程） |
//! | 解冻 | 回到 false，`frozen` 归一为 `None` |
//! | 重复冻结 | `CONFLICT` + `alreadyFrozen` + 解冻修正路径 |

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::samples::filled_project;

fn dispatcher_with_project() -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(
            std::env::temp_dir().join(format!("yeban-mcp-freeze-{}.yeban", std::process::id())),
            filled_project(),
            false,
            yeban_model::samples::filled_project_assets(),
        )
        .expect("注入规范工程");
    dispatcher
}

fn call_any(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let auth = format!("Bearer {}", dispatcher.expected_token().expose());
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    assert_eq!(
        outcome.error_code(),
        None,
        "`{name}` 不得是 JSON-RPC 层错误"
    );
    outcome.response.expect("响应").result.expect("result")
}

fn call(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let result = call_any(dispatcher, name, arguments);
    assert_eq!(result["status"], "success", "`{name}` 失败: {result}");
    result["data"].clone()
}

fn track_id(dispatcher: &Dispatcher) -> String {
    dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .values()
        .find(|track| track.name == "Bass")
        .unwrap_or_else(|| panic!("Bass 轨不在规范工程里"))
        .id
        .to_canonical_string()
}

fn is_frozen(dispatcher: &Dispatcher, id: &str) -> bool {
    let parsed = id.parse::<yeban_model::EntityId>().expect("轨身份");
    dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .track(&parsed)
        .expect("轨")
        .is_frozen()
}

#[test]
fn freeze_commits_frozen_state_to_the_project() {
    let mut dispatcher = dispatcher_with_project();
    let id = track_id(&dispatcher);
    assert!(!is_frozen(&dispatcher, &id), "夹具起点必须未冻结");
    let data = call(
        &mut dispatcher,
        "yeban_freeze_track",
        json!({ "trackId": id, "autoMerge": true, "includeOps": true }),
    );
    let ops = data["proposal"]["ops"].as_array().expect("op 数组");
    assert_eq!(ops.len(), 1, "冻结只提交一条 Op::SetTrackFrozen");
    assert!(
        ops[0].to_string().contains("SetTrackFrozen"),
        "op 必须是 SetTrackFrozen: {}",
        ops[0]
    );
    assert!(is_frozen(&dispatcher, &id), "冻结必须落进工程");
}

#[test]
fn unfreeze_restores_live_render_state() {
    let mut dispatcher = dispatcher_with_project();
    let id = track_id(&dispatcher);
    call(
        &mut dispatcher,
        "yeban_freeze_track",
        json!({ "trackId": id, "autoMerge": true }),
    );
    assert!(is_frozen(&dispatcher, &id));
    call(
        &mut dispatcher,
        "yeban_unfreeze_track",
        json!({ "trackId": id, "autoMerge": true }),
    );
    assert!(!is_frozen(&dispatcher, &id), "解冻必须恢复实时渲染状态");
    let track = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .track(&id.parse().expect("轨身份"))
        .expect("轨")
        .clone();
    assert!(track.frozen.is_none(), "解冻落盘归一为 None");
}

#[test]
fn repeated_freeze_is_a_loud_conflict_with_a_corrective_hint() {
    let mut dispatcher = dispatcher_with_project();
    let id = track_id(&dispatcher);
    call(
        &mut dispatcher,
        "yeban_freeze_track",
        json!({ "trackId": id, "autoMerge": true }),
    );
    let result = call_any(
        &mut dispatcher,
        "yeban_freeze_track",
        json!({ "trackId": id, "autoMerge": true }),
    );
    assert_eq!(result["status"], "error", "重复冻结必须响亮拒绝");
    assert_eq!(result["error"]["code"], "CONFLICT");
    assert_eq!(result["error"]["data"]["reason"], "alreadyFrozen");
    let hint = result["error"]["data"]["hint"].as_str().expect("修正路径");
    assert!(
        hint.contains("yeban_unfreeze_track"),
        "错误必须指明解冻这一步: {hint}"
    );
}
