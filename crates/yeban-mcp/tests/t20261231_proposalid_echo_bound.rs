//! T-FIX-2020788 (ISS-MYAKXBLR-08D3ED): a 100k-char malformed
//! `proposalId` on merge/reject must be rejected loudly with a bounded
//! error receipt (truncated echo + total length), `stateChanged:false`,
//! and the project untouched, instead of echoing the input back at
//! linear size in the receipt.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const UNKNOWN_ULID: &str = "01J8ZQ000000000000000000DZ";

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args }
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(&resp).expect("serialize response");
    if value["result"].is_null() {
        // Request-layer rejection: normalize the JSON-RPC error object
        // into the same shape domain failures use.
        json!({ "status": "error", "error": value["error"] })
    } else {
        value["result"].clone()
    }
}

fn open_project(dispatcher: &mut Dispatcher) {
    let path = std::env::temp_dir().join(format!(
        "yeban-proposalid-echo-bound-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "ProposalIdBound" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
}

fn assert_bounded_rejection(resp: &Value, tool: &str) {
    assert_ne!(resp["status"], "success", "{tool} must reject: {resp}");
    let whole = serde_json::to_string(resp).expect("serialize receipt");
    assert!(
        whole.len() < 4096,
        "{tool} receipt must stay bounded, got {} bytes",
        whole.len()
    );
    assert!(
        whole.contains("100000"),
        "{tool} receipt must disclose total input length"
    );
    let data = &resp["error"]["data"];
    assert_eq!(data["stateChanged"], false, "{tool} data: {data}");
    // Length is validated first (ULID is 26 chars): the receipt names
    // the bound and the received length, never the input itself.
    assert_eq!(
        data["reason"], "paramLengthOutOfRange",
        "{tool} must reject on length first: {data}"
    );
    assert_eq!(data["received"], 100_000, "{tool} data: {data}");
    assert_eq!(data["expected"]["maxLength"], 26, "{tool} data: {data}");
}

#[test]
fn oversized_proposal_id_merge_and_reject_receipts_stay_bounded() {
    let mut dispatcher = new_dispatcher();
    open_project(&mut dispatcher);
    let huge = "0".repeat(100_000);

    let merged = call_tool(
        &mut dispatcher,
        "yeban_merge_proposal",
        json!({ "proposalId": huge }),
    );
    assert_bounded_rejection(&merged, "yeban_merge_proposal");

    let rejected = call_tool(
        &mut dispatcher,
        "yeban_reject_proposal",
        json!({ "proposalId": huge, "reason": "bound check" }),
    );
    assert_bounded_rejection(&rejected, "yeban_reject_proposal");

    // dryRun must not echo the oversized argument back either.
    let dry_merge = call_tool(
        &mut dispatcher,
        "yeban_merge_proposal",
        json!({ "proposalId": huge, "dryRun": true }),
    );
    assert_bounded_rejection(&dry_merge, "yeban_merge_proposal dryRun");
    let dry_reject = call_tool(
        &mut dispatcher,
        "yeban_reject_proposal",
        json!({ "proposalId": huge, "reason": "bound check", "dryRun": true }),
    );
    assert_bounded_rejection(&dry_reject, "yeban_reject_proposal dryRun");

    // Control: a well-formed unknown ULID still reaches proposal lookup.
    let unknown = call_tool(
        &mut dispatcher,
        "yeban_merge_proposal",
        json!({ "proposalId": UNKNOWN_ULID }),
    );
    assert_ne!(unknown["status"], "success", "unknown must reject");
    assert_eq!(
        unknown["error"]["code"], "PROPOSAL_NOT_FOUND",
        "unknown well-formed id: {unknown}"
    );
}
