//! T-FIX-2021103 (ISS-MYC1J7JY-D03A75): an illegal map-point `tick`
//! (`setTimeSignaturePoint` / `setTempoPoint`, schema `minimum: 1`)
//! rejects loudly, but its `nextStep` must not "correct" `ops[0].tick`
//! to 0 and call 0 a legal value: replaying that template re-triggered
//! the same `tempoMapZeroTick` rejection forever. Following the shared
//! scalar-repair rule (T-FIX-2021068), the template keeps the original
//! tick verbatim, is marked `needsReplacement`, and tells the caller to
//! supply an integer tick >= 1 explicitly instead of guessing a
//! writable map point (tick 1 would silently write a point the caller
//! never asked for).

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

fn open_project(dispatcher: &mut Dispatcher) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-tempo-tick-nextstep-{}-{seq}.yeban",
        std::process::id()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "TempoTick" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["data"]["project"];
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track")
}

fn edit(dispatcher: &mut Dispatcher, track_id: &str, ops: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    )
}

/// The rejected op's `nextStep` must preserve the illegal tick, demand
/// an explicit replacement, never claim 0 is legal, and never replay
/// verbatim into a successful write.
fn assert_map_tick_template(dispatcher: &mut Dispatcher, resp: &Value, tick: &Value) {
    assert_ne!(resp["status"], "success", "call must reject: {resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["stateChanged"], false, "data: {data}");
    let expected_reason = if tick == &json!(0) {
        "tempoMapZeroTick"
    } else {
        "valueMustBeUnsignedInteger"
    };
    assert_eq!(data["reason"], expected_reason, "data: {data}");
    let next = &data["nextStep"];
    assert_eq!(
        next["needsReplacement"], true,
        "nextStep must be marked needsReplacement: {next}"
    );
    let action = next["action"].as_str().unwrap_or("");
    assert!(
        !action.contains("legal value 0"),
        "nextStep must not claim 0 is a legal value: {action}"
    );
    assert_eq!(
        &next["arguments"]["ops"][0]["tick"], tick,
        "template must keep the original tick verbatim, not guess 0 or 1: {next}"
    );
    let replay = call_tool(dispatcher, "yeban_edit_notes", next["arguments"].clone());
    assert_ne!(
        replay["status"], "success",
        "verbatim nextStep replay must not succeed: {replay}"
    );
    assert_eq!(
        replay["error"]["data"]["stateChanged"], false,
        "replay must not change state: {replay}"
    );
}

#[test]
fn time_signature_point_illegal_tick_next_step_not_legal_zero() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    for tick in [
        json!(0),
        json!(-960),
        json!(1.5),
        json!("3840"),
        Value::Null,
    ] {
        let resp = edit(
            &mut dispatcher,
            &track_id,
            json!([{ "kind": "setTimeSignaturePoint", "tick": tick, "timeSignature": "3/4" }]),
        );
        assert_map_tick_template(&mut dispatcher, &resp, &tick);
    }
    // A caller-supplied legal tick still writes the map point.
    let ok = edit(
        &mut dispatcher,
        &track_id,
        json!([{ "kind": "setTimeSignaturePoint", "tick": 3840, "timeSignature": "3/4" }]),
    );
    assert_eq!(ok["status"], "success", "legal tick must succeed: {ok}");
}

#[test]
fn tempo_point_illegal_tick_next_step_not_legal_zero() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    for tick in [
        json!(0),
        json!(-960),
        json!(1.5),
        json!("3840"),
        Value::Null,
    ] {
        let resp = edit(
            &mut dispatcher,
            &track_id,
            json!([{ "kind": "setTempoPoint", "tick": tick, "bpm": 100 }]),
        );
        assert_map_tick_template(&mut dispatcher, &resp, &tick);
    }
    let ok = edit(
        &mut dispatcher,
        &track_id,
        json!([{ "kind": "setTempoPoint", "tick": 3840, "bpm": 100 }]),
    );
    assert_eq!(ok["status"], "success", "legal tick must succeed: {ok}");
}
