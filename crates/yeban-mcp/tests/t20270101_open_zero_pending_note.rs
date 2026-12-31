//! Regression tests (T-FIX-2020714): with zero open proposals the
//! `pendingProposals.note` on open/close receipts must say there are no
//! unmerged proposals, matching `yeban_query_project`, instead of claiming
//! unmerged proposals were persisted by the last save.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let value = domain::execute(domain, &call).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-open-zero-pending-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn assert_zero_pending_note(data: &Value, surface: &str) {
    let pending = &data["pendingProposals"];
    assert_eq!(pending["count"], json!(0), "{surface}: {data}");
    assert_eq!(pending["proposalIds"], json!([]), "{surface}: {pending}");
    assert_eq!(
        pending["note"],
        json!("当前没有未合并提案。"),
        "{surface}: {pending}"
    );
}

#[test]
fn zero_pending_open_and_save_notes_match_query() {
    let dir = scratch_dir("open");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();

    // Freshly created project: never saved, zero proposals.
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    assert_zero_pending_note(&opened, "open create");

    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"] }),
    );
    assert_zero_pending_note(&query, "query");

    // Close receipt always discloses the pending set; zero proposals must
    // not claim a proposal segment was persisted or preserved.
    let closed = run_tool(&mut domain, "yeban_close_project", json!({}));
    assert_zero_pending_note(&closed, "close");

    // Reopen the clean saved project in a fresh domain.
    let mut domain = Domain::new();
    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_zero_pending_note(&reopened, "open existing");

    let _ = std::fs::remove_dir_all(&dir);
}
