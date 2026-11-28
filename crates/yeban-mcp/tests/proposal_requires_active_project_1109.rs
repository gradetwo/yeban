//! T-FIX-1109：提案 merge/reject 的**活跃工程前提**必须先于提案查找。
//!
//! 证据链（活尖端复核）：
//! - `merge_plan` / `reject_plan` 直接 `domain.proposal(id)`，没有 `require_active`；
//! - 无活跃工程时 `yeban_list_proposals` 按设计返回空列表；
//! - recovery 把 `PROPOSAL_NOT_FOUND` 指向 list，于是 merge 的恢复链断在“先列提案”。
//!
//! 本文件钉两路：无活跃工程 ⇒ `NO_ACTIVE_PROJECT` 且 nextStep 指 open/create；
//! 有活跃工程但提案不存在 ⇒ 仍是 `PROPOSAL_NOT_FOUND`。

use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_mcp::Dispatcher;
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{HostAction, Plan, apply_host_action};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::ErrorCode;
use yeban_model::EntityId;

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

fn open_project(dispatcher: &mut Dispatcher) {
    dispatcher
        .domain_mut()
        .open_in_memory(
            PathBuf::from("/tmp/yeban-tfix-1109.yeban"),
            yeban_model::samples::filled_project(),
            false,
        )
        .expect("注入活跃工程");
}

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "tfix-1109",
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

fn fault_code(fault: &Fault) -> Option<&'static str> {
    match fault {
        Fault::Domain { code, .. } => Some(code.as_str()),
        Fault::Impl { .. } => None,
    }
}

fn assert_next_step_opens_or_creates(response: &Value) {
    let next = &response["error"]["data"]["nextStep"];
    assert_eq!(next["tool"], "yeban_open_project", "{response}");
    assert!(next["arguments"].is_object(), "{response}");
    let action = next["action"].as_str().expect("nextStep.action");
    assert!(
        action.contains("打开") && (action.contains("新建") || action.contains("create")),
        "无活跃工程的下一步必须同时给出打开与新建两条路: {action:?}"
    );
}

#[test]
fn merge_without_active_project_reports_no_active_and_points_to_open_or_create() {
    let (mut dispatcher, auth) = dispatcher();
    let proposal_id = EntityId::new().to_canonical_string();
    let response = call(
        &mut dispatcher,
        &auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal_id, "commitMessage": "m"}),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(
        response["error"]["code"], "NO_ACTIVE_PROJECT",
        "无活跃工程必须先报 NO_ACTIVE_PROJECT，而不是 PROPOSAL_NOT_FOUND: {response}"
    );
    assert_eq!(response["error"]["data"]["reason"], "noActiveProject");
    assert_next_step_opens_or_creates(&response);

    // 同一会话的 list 仍然按设计返回空列表：不把只读面误加工程前提。
    let listed = call(&mut dispatcher, &auth, "yeban_list_proposals", json!({}));
    assert_eq!(listed["status"], "success", "{listed}");
    assert_eq!(listed["data"]["openCount"], 0, "{listed}");
    assert_eq!(listed["data"]["proposals"], json!([]), "{listed}");
}

#[test]
fn reject_without_active_project_reports_no_active() {
    let (mut dispatcher, auth) = dispatcher();
    let proposal_id = EntityId::new().to_canonical_string();
    let response = call(
        &mut dispatcher,
        &auth,
        "yeban_reject_proposal",
        json!({"proposalId": proposal_id, "reason": "no project"}),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(
        response["error"]["code"], "NO_ACTIVE_PROJECT",
        "无活跃工程的拒绝也必须先报 NO_ACTIVE_PROJECT: {response}"
    );
    assert_next_step_opens_or_creates(&response);
}

#[test]
fn missing_proposal_with_active_project_still_reports_proposal_not_found() {
    let (mut dispatcher, auth) = dispatcher();
    open_project(&mut dispatcher);
    let missing = EntityId::new().to_canonical_string();
    for (tool, arguments) in [
        (
            "yeban_merge_proposal",
            json!({"proposalId": missing, "commitMessage": "m"}),
        ),
        (
            "yeban_reject_proposal",
            json!({"proposalId": missing, "reason": "r"}),
        ),
    ] {
        let response = call(&mut dispatcher, &auth, tool, arguments);
        assert_eq!(response["status"], "error", "{tool}: {response}");
        assert_eq!(
            response["error"]["code"], "PROPOSAL_NOT_FOUND",
            "{tool} 在有活跃工程时仍须报 PROPOSAL_NOT_FOUND: {response}"
        );
        assert_eq!(response["error"]["data"]["reason"], "proposalNotFound");
        assert_eq!(
            response["error"]["data"]["nextStep"]["tool"], "yeban_list_proposals",
            "{tool}: {response}"
        );
    }
}

/// 宿主抽屉的**预览**也不能在无工程时给出空 diff；预览与施加同一句前提。
#[test]
fn host_previews_without_active_project_report_no_active() {
    let (dispatcher, _auth) = dispatcher();
    let proposal_id = EntityId::new().to_canonical_string();
    let merge = Plan::Host(HostAction::MergeProposal {
        proposal_id: proposal_id.clone(),
        commit_message: None,
    })
    .project_after(dispatcher.domain())
    .expect_err("无工程的宿主采纳预览必须失败");
    assert_eq!(
        fault_code(&merge),
        Some(ErrorCode::NoActiveProject.as_str()),
        "宿主采纳预览无工程必须先报 NO_ACTIVE_PROJECT: {merge:?}"
    );

    let reject = Plan::Host(HostAction::RejectProposal {
        proposal_id,
        reason: None,
    })
    .project_after(dispatcher.domain())
    .expect_err("无工程的宿主放弃预览也必须失败，不能给空 diff");
    assert_eq!(
        fault_code(&reject),
        Some(ErrorCode::NoActiveProject.as_str()),
        "宿主放弃预览无工程必须先报 NO_ACTIVE_PROJECT: {reject:?}"
    );
}

/// 宿主抽屉与工具面共用同一条前提：无工程时合并/放弃也必须是 `NO_ACTIVE_PROJECT`。
#[test]
fn host_merge_and_reject_without_active_project_report_no_active() {
    let (mut dispatcher, _auth) = dispatcher();
    let proposal_id = EntityId::new().to_canonical_string();
    let merge = apply_host_action(
        dispatcher.domain_mut(),
        HostAction::MergeProposal {
            proposal_id: proposal_id.clone(),
            commit_message: None,
        },
    )
    .expect_err("无工程的宿主采纳必须失败");
    assert_eq!(
        fault_code(&merge),
        Some(ErrorCode::NoActiveProject.as_str()),
        "宿主采纳无工程必须先报 NO_ACTIVE_PROJECT: {merge:?}"
    );

    let reject = apply_host_action(
        dispatcher.domain_mut(),
        HostAction::RejectProposal {
            proposal_id,
            reason: None,
        },
    )
    .expect_err("无工程的宿主放弃必须失败");
    assert_eq!(
        fault_code(&reject),
        Some(ErrorCode::NoActiveProject.as_str()),
        "宿主放弃无工程必须先报 NO_ACTIVE_PROJECT: {reject:?}"
    );
}
