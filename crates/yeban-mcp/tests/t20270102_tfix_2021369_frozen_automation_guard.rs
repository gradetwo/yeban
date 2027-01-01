//! T-FIX-2021369 (ISS-MYCJ4V1A-513633): automation point writes on a
//! frozen track must be rejected as a class, every lane alike, naming
//! the freeze with an unfreeze next step. TrackVolume used to apply
//! silently and change the frozen offline render; DeviceParam hit the
//! model guard as a bare CONFLICT. Unfrozen writes and frozen reads
//! stay allowed.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn call(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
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
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn assert_frozen_rejection(resp: &Value, lane: &str) {
    let text = serde_json::to_string(resp).expect("serialize rejection");
    assert_eq!(resp["status"], "error", "{lane} write must reject: {text}");
    assert!(
        text.contains("trackFrozen"),
        "{lane} rejection must carry reason trackFrozen, not a bare CONFLICT: {text}"
    );
    assert!(
        text.contains("is frozen"),
        "{lane} rejection must name the freeze: {text}"
    );
    assert!(
        text.contains("yeban_unfreeze_track"),
        "{lane} rejection must give the unfreeze next step: {text}"
    );
}

#[test]
fn frozen_track_automation_writes_rejected_for_every_lane() {
    let token = BearerToken::generate().token;
    let mut d = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let opened = call(&mut d, "yeban_open_project", json!({ "sample": "demo" }));
    assert_eq!(opened["status"], "success", "{opened}");
    let query = call(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("non-master track")
        .clone();

    // Unfrozen control: the same TrackVolume write succeeds.
    let control = call(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "point": { "tick": 0, "value": -6.0 }
        }),
    );
    assert_eq!(control["status"], "success", "unfrozen control: {control}");

    let frozen = call(
        &mut d,
        "yeban_freeze_track",
        json!({ "trackId": track_id, "autoMerge": true }),
    );
    assert_eq!(frozen["status"], "success", "{frozen}");

    let volume = call(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "point": { "tick": 960, "value": -12.0 }
        }),
    );
    assert_frozen_rejection(&volume, "TrackVolume");

    let device = call(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramIndex": 0,
            "point": { "tick": 960, "value": 0.5 }
        }),
    );
    assert_frozen_rejection(&device, "DeviceParam");

    // Read-only access to the frozen lane stays allowed, and the
    // rejected point was not written.
    let read = call(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [960] }),
    );
    assert_eq!(read["status"], "success", "frozen read: {read}");
    assert!(
        read["data"]["lane"]["points"]
            .as_array()
            .expect("lane points")
            .iter()
            .all(|point| point["tick"] != json!(960)),
        "rejected point must not be written: {read}"
    );
}
