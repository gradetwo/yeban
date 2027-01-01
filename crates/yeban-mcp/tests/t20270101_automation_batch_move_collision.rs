//! T-FIX-2021063: batch-move tick-collision warning must not depend on
//! input order. Moving A onto B's tick while B moves away in the same batch
//! leaves no same-tick pair in the final lane, so no collision warning may
//! fire in either order; a move onto a point that stays must still warn.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const POINT_A: &str = "01J8ZQ000000000000000000P1";
const POINT_B: &str = "01J8ZQ000000000000000000P2";
const POINT_C: &str = "01J8ZQ000000000000000000P3";

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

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
    if value["result"].is_null() {
        value
    } else {
        value["result"].clone()
    }
}

fn open_created(dispatcher: &mut Dispatcher, tag: &str) -> String {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "yeban-t20270101-batch-move-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join(format!("{tag}.yeban"));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": tag }),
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

fn edit_points(dispatcher: &mut Dispatcher, track_id: &str, points: Value) -> Value {
    let resp = call_tool(
        dispatcher,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": points,
        }),
    );
    assert_eq!(resp["status"], "success", "edit_automation failed: {resp}");
    resp
}

fn has_collision_warning(resp: &Value) -> bool {
    resp["data"]["warnings"].as_array().is_some_and(|warnings| {
        warnings
            .iter()
            .any(|w| w["code"] == "pointTickCollisionExistingPoint")
    })
}

fn seed_ab(dispatcher: &mut Dispatcher, tag: &str) -> String {
    let track_id = open_created(dispatcher, tag);
    edit_points(
        dispatcher,
        &track_id,
        json!([
            { "tick": 0, "value": -3.0, "pointId": POINT_A },
            { "tick": 960, "value": -6.0, "pointId": POINT_B },
        ]),
    );
    track_id
}

#[test]
fn t20270101_batch_move_collision_warning_order_independent() {
    // Order 1: A moves onto B's tick first, B vacates later in the batch.
    let mut d = new_dispatcher();
    let track_id = seed_ab(&mut d, "a-first");
    let resp = edit_points(
        &mut d,
        &track_id,
        json!([
            { "tick": 960, "value": -3.0, "pointId": POINT_A },
            { "tick": 1920, "value": -6.0, "pointId": POINT_B },
        ]),
    );
    assert!(
        !has_collision_warning(&resp),
        "A-first batch move leaves no same-tick pair, must not warn: {resp}"
    );

    // Order 2: B vacates first, then A moves onto the freed tick.
    let mut d = new_dispatcher();
    let track_id = seed_ab(&mut d, "b-first");
    let resp = edit_points(
        &mut d,
        &track_id,
        json!([
            { "tick": 1920, "value": -6.0, "pointId": POINT_B },
            { "tick": 960, "value": -3.0, "pointId": POINT_A },
        ]),
    );
    assert!(
        !has_collision_warning(&resp),
        "B-first batch move leaves no same-tick pair, must not warn: {resp}"
    );

    // Swap: A and B exchange ticks in one batch, either order.
    let mut d = new_dispatcher();
    let track_id = seed_ab(&mut d, "swap");
    let resp = edit_points(
        &mut d,
        &track_id,
        json!([
            { "tick": 960, "value": -3.0, "pointId": POINT_A },
            { "tick": 0, "value": -6.0, "pointId": POINT_B },
        ]),
    );
    assert!(
        !has_collision_warning(&resp),
        "tick swap leaves no same-tick pair, must not warn: {resp}"
    );

    // Control: A moves onto B's tick while B stays put in the final lane;
    // the genuine collision must still warn.
    let mut d = new_dispatcher();
    let track_id = seed_ab(&mut d, "control");
    let resp = edit_points(
        &mut d,
        &track_id,
        json!([
            { "tick": 960, "value": -3.0, "pointId": POINT_A },
            { "tick": 2880, "value": -9.0, "pointId": POINT_C },
        ]),
    );
    assert!(
        has_collision_warning(&resp),
        "move onto a staying point is a real collision and must warn: {resp}"
    );
}
