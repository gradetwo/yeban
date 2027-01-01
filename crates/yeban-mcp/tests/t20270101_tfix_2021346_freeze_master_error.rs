//! T-FIX-2021346: freezing the Master track must be rejected as a master-bus
//! refusal, not misdiagnosed as an already-frozen track, and the error data
//! must not leak a raw Rust Debug dump (ISS-MYCETRF5-6F7F78).

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::domain::error::from_model;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::{EntityId, ModelError};

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

fn assert_no_debug_dump(text: &str) {
    for marker in ["FrozenTrack {", "MasterBusFrozen {", "EntityId(Ulid"] {
        assert!(
            !text.contains(marker),
            "error must not leak Rust Debug marker {marker}: {text}"
        );
    }
}

#[test]
fn freeze_master_error_names_master_bus_without_claiming_frozen() {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let opened = call_tool(
        &mut dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success", "open demo failed: {opened}");
    let queried = call_tool(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["master_bus_track_id"], "compact": true }),
    );
    let master_id = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();

    for extra in [json!({ "autoMerge": true }), json!({ "dryRun": true })] {
        let mut args = json!({ "trackId": master_id });
        args.as_object_mut()
            .expect("args object")
            .extend(extra.as_object().expect("extra object").clone());
        let rejected = call_tool(&mut dispatcher, "yeban_freeze_track", args);
        let text = serde_json::to_string(&rejected).expect("serialize rejection");
        assert_eq!(
            rejected["status"], "error",
            "freezing Master must be rejected: {text}"
        );
        assert!(
            text.contains("master bus cannot be frozen"),
            "rejection must state the master bus cannot be frozen: {text}"
        );
        assert!(
            !text.contains("is frozen"),
            "rejection must not claim the unfrozen Master track is frozen: {text}"
        );
        assert_no_debug_dump(&text);
    }
}

#[test]
fn frozen_track_error_still_says_frozen_without_debug_dump() {
    let error = ModelError::FrozenTrack {
        track_id: EntityId::new(),
        op: "SetTrackName",
        detail: "unfreeze first to edit content",
    };
    let fault = from_model("proposal simulation", &error);
    let rendered = fault
        .to_tool_response()
        .expect("domain fault renders as tool response");
    let text = serde_json::to_string(&rendered).expect("serialize fault");
    assert!(
        text.contains("is frozen"),
        "a genuinely frozen track must still be diagnosed as frozen: {text}"
    );
    assert_no_debug_dump(&text);
}
