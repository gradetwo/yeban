//! T-FIX-20260306: `willCreate.sections[]` must list only newly created sections,
//! never `setSection` rename/color/move updates echoed back from large batches.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

fn open_scratch_project(dispatcher: &mut Dispatcher) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "yeban_willcreate_sections_{}_{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 0 }
        }),
    );
    assert_eq!(
        opened["status"], "success",
        "create scratch project: {opened}"
    );
    path
}

fn edit_notes(dispatcher: &mut Dispatcher, ops: Vec<Value>) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    )
}

#[test]
fn set_section_updates_are_not_echoed_in_will_create() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);
    let count = 256usize;
    let ids: Vec<EntityId> = (0..count).map(|_| EntityId::new()).collect();
    let span = 960i64;

    let create_ops: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            json!({
                "kind": "setSection",
                "section": {
                    "sectionId": id.to_canonical_string(),
                    "create": true,
                    "name": format!("Section {i:03}"),
                    "startTick": i as i64 * span,
                    "endTick": (i as i64 + 1) * span,
                }
            })
        })
        .collect();
    let created = edit_notes(&mut dispatcher, create_ops);
    assert_eq!(
        created["status"], "success",
        "create 256 sections: {created}"
    );
    assert_eq!(created["data"]["autoMerged"], true);
    assert!(created["data"].get("merge").is_some(), "merge receipt kept");
    assert!(created["data"].get("proposal").is_some(), "proposal kept");
    assert!(created["data"].get("created").is_some(), "created kept");
    let created_sections = created["data"]["willCreate"]["sections"]
        .as_array()
        .expect("willCreate.sections array");
    assert_eq!(
        created_sections.len(),
        count,
        "new sections must remain listed in willCreate.sections"
    );
    assert_eq!(
        created["data"]["willCreate"]["opCount"], count,
        "opCount must still reflect compiled ops"
    );

    let rename_ops: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            json!({
                "kind": "setSection",
                "section": {
                    "sectionId": id.to_canonical_string(),
                    "name": format!("Renamed {i:03}"),
                }
            })
        })
        .collect();
    let renamed = edit_notes(&mut dispatcher, rename_ops);
    assert_eq!(
        renamed["status"], "success",
        "rename 256 sections: {renamed}"
    );
    assert_eq!(renamed["data"]["autoMerged"], true);
    assert_eq!(
        renamed["data"]["willCreate"]["sections"],
        json!([]),
        "rename-only batch must not echo updated sections in willCreate.sections"
    );
    assert_eq!(renamed["data"]["willCreate"]["opCount"], count);

    let color_ops: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({
                "kind": "setSection",
                "section": {
                    "sectionId": id.to_canonical_string(),
                    "color": "#336699",
                }
            })
        })
        .collect();
    let colored = edit_notes(&mut dispatcher, color_ops);
    assert_eq!(
        colored["status"], "success",
        "color 256 sections: {colored}"
    );
    assert_eq!(
        colored["data"]["willCreate"]["sections"],
        json!([]),
        "color-only batch must not echo updated sections"
    );

    let move_ops: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            json!({
                "kind": "setSection",
                "section": {
                    "sectionId": id.to_canonical_string(),
                    "endTick": i as i64 * span + span / 2,
                }
            })
        })
        .collect();
    let moved = edit_notes(&mut dispatcher, move_ops);
    assert_eq!(moved["status"], "success", "shrink 256 sections: {moved}");
    assert_eq!(
        moved["data"]["willCreate"]["sections"],
        json!([]),
        "range update batch must not echo updated sections"
    );

    let create_len = serde_json::to_string(&created).unwrap().len();
    let rename_len = serde_json::to_string(&renamed).unwrap().len();
    assert!(
        rename_len * 2 < create_len,
        "rename-only response should be far smaller than create roster: create={create_len} rename={rename_len}"
    );

    let duplicate_ops = vec![
        json!({
            "kind": "setSection",
            "section": { "sectionId": ids[0].to_canonical_string(), "name": "Dup Name" }
        }),
        json!({
            "kind": "setSection",
            "section": { "sectionId": ids[1].to_canonical_string(), "name": "Dup Name" }
        }),
    ];
    let rejected = edit_notes(&mut dispatcher, duplicate_ops);
    assert_eq!(
        rejected["isError"], true,
        "duplicate rename must be rejected: {rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["reason"], "duplicateSectionName",
        "reason must be unchanged: {rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["opIndex"], 1,
        "failing opIndex must be unchanged: {rejected}"
    );

    let closed = call_tool(&mut dispatcher, "yeban_close_project", json!({}));
    assert_ne!(closed["isError"], true, "close scratch project: {closed}");
    let _ = std::fs::remove_file(path);
}
