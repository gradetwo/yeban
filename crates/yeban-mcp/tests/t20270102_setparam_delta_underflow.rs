//! T-FIX-2021438 (ISS-MYCUI330-3FD223): a nonzero `setParam` delta so
//! tiny it narrows f64 -> f32 to exactly 0.0 (e.g. 1e-50) used to
//! succeed as a silent no-op in all three lanes (TrackVolume,
//! TrackPan, DeviceParam), indistinguishable from passing delta 0.
//! Overflow already rejects loudly (`nonFiniteValue`); underflow to
//! zero must reject the same way, naming the original value. A
//! subnormal-but-representable delta (1e-45) and a normal delta must
//! keep working.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV_A: &str = "01J8ZQ000000000000000000DA";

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

fn open_project_with_filter(dispatcher: &mut Dispatcher) -> String {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban-setparam-delta-underflow-{}-{seq}.yeban",
        std::process::id()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "Underflow" }),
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
    let inserted = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_id,
                "device": {
                    "deviceId": DEV_A,
                    "name": "Filter",
                    "kind": "InternalEffect",
                    "params": [
                        { "name": "cutoff_hz", "value": 1000.0 },
                        { "name": "resonance", "value": 0.5 }
                    ]
                }
            }]
        }),
    );
    assert_eq!(inserted["status"], "success", "insert failed: {inserted}");
    track_id
}

fn set_param_delta(dispatcher: &mut Dispatcher, track_id: &str, lane_op: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": [lane_op] }),
    )
}

fn lane_ops(track_id: &str, delta: Value) -> Vec<Value> {
    vec![
        json!({
            "kind": "setParam", "trackId": track_id,
            "lane": "TrackVolume", "delta": delta
        }),
        json!({
            "kind": "setParam", "trackId": track_id,
            "lane": "TrackPan", "delta": delta
        }),
        json!({
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "deviceId": DEV_A, "paramName": "resonance", "delta": delta
        }),
    ]
}

#[test]
fn tiny_nonzero_delta_rejected_in_all_three_lanes() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project_with_filter(&mut dispatcher);

    for op in lane_ops(&track_id, json!(1e-50)) {
        let resp = set_param_delta(&mut dispatcher, &track_id, op.clone());
        assert_ne!(
            resp["status"], "success",
            "1e-50 delta must not silently no-op: {resp}"
        );
        let data = &resp["error"]["data"];
        assert_eq!(data["reason"], "valueUnderflowsToZero", "data: {data}");
        assert_eq!(data["field"], "delta", "data: {data}");
        let echoed = data["value"].as_f64().expect("original value echoed");
        assert!(
            echoed > 0.0 && echoed < 1e-45,
            "detail must name the original tiny value: {data}"
        );
        // The recovery template must keep the rejected delta and be
        // marked non-replayable, like the overflow rejection.
        let next = &data["nextStep"];
        assert_eq!(next["needsReplacement"], true, "nextStep: {next}");
        let kept = next["arguments"]["ops"][0]["delta"]
            .as_f64()
            .expect("nextStep delta");
        assert!(
            kept > 0.0 && kept < 1e-45,
            "nextStep must keep the original delta: {next}"
        );
    }

    // dryRun takes the same parse path and must reject identically.
    let resp = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true, "dryRun": true,
            "ops": [{
                "kind": "setParam", "trackId": track_id,
                "lane": "TrackVolume", "delta": 1e-50
            }]
        }),
    );
    assert_ne!(resp["status"], "success", "dryRun must reject: {resp}");
    assert_eq!(
        resp["error"]["data"]["reason"], "valueUnderflowsToZero",
        "resp: {resp}"
    );
}

#[test]
fn subnormal_and_normal_delta_still_succeed() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project_with_filter(&mut dispatcher);

    // 1e-45 narrows to a nonzero f32 subnormal: still accepted.
    for op in lane_ops(&track_id, json!(1e-45)) {
        let resp = set_param_delta(&mut dispatcher, &track_id, op);
        assert_eq!(resp["status"], "success", "1e-45 control failed: {resp}");
    }
    // Normal delta: no regression.
    for op in lane_ops(&track_id, json!(0.01)) {
        let resp = set_param_delta(&mut dispatcher, &track_id, op);
        assert_eq!(resp["status"], "success", "normal delta failed: {resp}");
    }
    // Explicit zero remains a legal no-op request.
    for op in lane_ops(&track_id, json!(0.0)) {
        let resp = set_param_delta(&mut dispatcher, &track_id, op);
        assert_eq!(resp["status"], "success", "zero delta failed: {resp}");
    }
}
