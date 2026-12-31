//! T-FIX-2020595: multiselect error attribution must name the submitted
//! op (ISS-MYA1Z0LN-675E12), and audition `seconds<=0` nextStep must not
//! "correct" to the illegal bound itself (ISS-MYA1YZSJ-1EFA92).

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
        "yeban-t2020595-{}-{}-{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "T2020595" }),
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

const BOGUS: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

#[test]
fn multiselect_error_names_submitted_op() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);

    // Single submitted op expanding to two: bogus member is ops[0].
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{ "kind": "setTrackMute", "trackIds": [track_id, BOGUS], "value": true }]
        }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["opIndex"], 0, "{resp}");
    assert_eq!(data["field"], "trackIds", "{resp}");
    assert_eq!(data["received"], BOGUS, "{resp}");

    // Bogus member in the second submitted op reports opIndex 1, not 2.
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [
                { "kind": "setTempo", "bpm": 121 },
                { "kind": "setTrackMute", "trackIds": [track_id, BOGUS], "value": true }
            ]
        }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["opIndex"], 1, "{resp}");
    assert_eq!(data["field"], "trackIds", "{resp}");
    assert_eq!(data["received"], BOGUS, "{resp}");

    // Placement multiselect names placementIds, not the envelope clipId.
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{ "kind": "setClipPlacementMuted", "trackId": track_id, "placementIds": [BOGUS], "muted": true }]
        }),
    );
    assert_ne!(resp["status"], "success", "{resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["opIndex"], 0, "{resp}");
    assert_eq!(data["field"], "placementIds", "{resp}");
    assert_eq!(data["received"], BOGUS, "{resp}");
}

#[test]
fn audition_seconds_zero_next_step_is_legal() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);
    let proposal = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": false,
            "ops": [{ "kind": "setTempo", "bpm": 90 }]
        }),
    );
    assert_eq!(proposal["status"], "success", "{proposal}");
    let proposal_id = proposal["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();

    for seconds in [0, -1] {
        let resp = call_tool(
            &mut dispatcher,
            "yeban_audition_proposal",
            json!({ "proposalId": proposal_id, "seconds": seconds }),
        );
        assert_ne!(resp["status"], "success", "{resp}");
        let data = &resp["error"]["data"];
        assert_eq!(data["reason"], "secondsOutOfRange", "{resp}");
        let corrected = data["nextStep"]["arguments"]["seconds"]
            .as_f64()
            .expect("nextStep seconds");
        assert!(
            corrected > 0.0 && corrected <= 30.0,
            "nextStep must be legal, got {corrected}: {resp}"
        );
        let action = data["nextStep"]["action"].as_str().unwrap_or("");
        assert!(action.contains("(0, 30]"), "action: {action}");
    }
}
