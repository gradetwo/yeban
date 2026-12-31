//! T-FIX-2020806 (ISS-MYANI8UE-F09772): a placement sub-error on a call
//! whose `ops` was the legal empty array must not invent a placeholder
//! op in `nextStep.arguments` (unknown-field shape may omit arguments
//! entirely), and the placeholder warning in
//! `nextStep.action` must not be appended twice.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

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
    value["result"].clone()
}

/// Open a fresh project, place one clip at tick 0, and return
/// `(track_id, clip_id, placement_id)`.
fn placed_clip(dispatcher: &mut Dispatcher) -> (String, String, String) {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-t2020806-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "T2020806" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["data"]["project"];
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    let track_id = project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    let created = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "T2020806 clip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 960 }
        }),
    );
    assert_eq!(
        created["status"], "success",
        "create clip failed: {created}"
    );
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let clips = &queried["data"]["project"]["tracks"][&track_id]["clips"];
    let (placement_id, placement) = clips
        .as_object()
        .and_then(|clips| clips.iter().next())
        .expect("one placement");
    let clip_id = placement["clip_id"]
        .as_str()
        .expect("placement clip_id")
        .to_owned();
    (track_id, clip_id, placement_id.clone())
}

fn assert_no_invented_placeholder_op(resp: &Value, require_arguments: bool) {
    let next = &resp["error"]["data"]["nextStep"];
    if require_arguments {
        assert!(next["arguments"].is_object(), "nextStep arguments: {resp}");
    }
    if next["arguments"].is_object() {
        assert_eq!(
            next["arguments"]["ops"],
            json!([]),
            "nextStep must keep the legal empty ops array, not invent a placeholder op: {resp}"
        );
    }
    let serialized = next.to_string();
    assert!(
        !serialized.contains("<replace>"),
        "nextStep.arguments must not carry an invented placeholder: {resp}"
    );
    let placeholders = next["placeholders"].as_array().cloned().unwrap_or_default();
    assert!(
        !placeholders.iter().any(|p| p == "ops[0].kind"),
        "placeholders must not name an invented op: {resp}"
    );
    let action = next["action"].as_str().unwrap_or_default();
    assert!(
        action.matches("占位符").count() <= 1,
        "placeholder warning must appear at most once in action: {action}"
    );
}

#[test]
fn placement_move_out_of_range_empty_ops_next_step() {
    let mut dispatcher = new_dispatcher();
    let (_track_id, _clip_id, placement_id) = placed_clip(&mut dispatcher);
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "move", "placementId": placement_id, "deltaTick": -2000 }
        }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    assert_eq!(
        resp["error"]["data"]["reason"], "placementMoveOutOfRange",
        "{resp}"
    );
    assert_no_invented_placeholder_op(&resp, true);
    // Replaying the nextStep arguments verbatim must not trip the
    // placeholder guard; it may fail the same domain check again.
    let next_args = resp["error"]["data"]["nextStep"]["arguments"].clone();
    let replay = call_tool(&mut dispatcher, "yeban_edit_notes", next_args);
    assert_ne!(
        replay["error"]["data"]["reason"], "placeholderArgument",
        "verbatim nextStep replay must not hit placeholderArgument: {replay}"
    );
}

#[test]
fn unknown_placement_field_empty_ops_next_step() {
    let mut dispatcher = new_dispatcher();
    let (_track_id, clip_id, placement_id) = placed_clip(&mut dispatcher);
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "clipId": clip_id,
            "ops": [],
            "placement": { "kind": "remove", "placementId": placement_id, "bogusField": 1 }
        }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    assert_eq!(
        resp["error"]["data"]["reason"], "unknownPlacementField",
        "{resp}"
    );
    assert_no_invented_placeholder_op(&resp, false);
}
