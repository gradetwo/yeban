//! T-FIX-2020629：edit_notes 模拟/预校验失败带正确 `opIndex`；多选展开
//! 一处错字段只报一条（affectedIds 点名）；setParam 的 `ops[].trackId`
//! 与顶层 `trackId` 不一致时响亮拒绝（绝不静默改到另一条轨），坏 op 级
//! `trackId` 的 `received` 报实际写错的那个值。

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0", "id": "1", "method": "tools/call",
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

struct Fixture {
    dispatcher: Dispatcher,
    track: String,
    other_track: String,
    aux: String,
}

fn fixture() -> Fixture {
    let mut dispatcher = new_dispatcher();
    let path = std::env::temp_dir().join(format!(
        "yeban-t20261231-2020629-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        &mut dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "T20261231" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_tool(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let track = queried["data"]["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|id| **id != master)
        .cloned()
        .expect("non-master track");
    let added = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "addTrack", "name": "Track 2", "trackKind": "Midi" },
            { "kind": "addTrack", "name": "Aux 1", "trackKind": "AuxReturn" },
        ]}),
    );
    assert_eq!(added["status"], "success", "addTrack failed: {added}");
    let queried = call_tool(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let ids: Vec<String> = queried["data"]["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let mut extras = ids.iter().filter(|id| **id != master && **id != track);
    let other_track = extras.next().cloned().expect("second track");
    let aux = extras.next().cloned().expect("aux track");
    Fixture {
        dispatcher,
        track,
        other_track,
        aux,
    }
}

fn track_volume(dispatcher: &mut Dispatcher, track: &str) -> f64 {
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    queried["data"]["project"]["tracks"][track]["volume_db"]
        .as_f64()
        .expect("volume_db")
}

#[test]
fn simulation_failures_carry_op_index_of_the_failing_op() {
    let mut fx = fixture();
    let master = call_tool(
        &mut fx.dispatcher,
        "yeban_query_project",
        json!({ "fields": ["master_bus_track_id"], "limit": 100 }),
    )["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let t1 = fx.track.clone();
    let aux = fx.aux.clone();
    // 模拟期失败的六类形态（全部来自模型 apply，不是编译期校验）：
    let failing_ops = vec![
        json!({ "kind": "removeRoutingNode", "nodeId": t1 }),
        json!({ "kind": "connectRouting", "edgeId": "01ARZ3NDEKTSV4RRFFQ69G5FAA",
                "sourceNode": t1, "destinationNode": master, "edgeKind": "Sidechain" }),
        json!({ "kind": "connectRouting", "edgeId": "01ARZ3NDEKTSV4RRFFQ69G5FAB",
                "sourceNode": t1, "destinationNode": t1, "edgeKind": "TrackToBus" }),
        json!({ "kind": "connectRouting", "edgeId": "01ARZ3NDEKTSV4RRFFQ69G5FAC",
                "sourceNode": master, "destinationNode": t1, "edgeKind": "TrackToBus" }),
        json!({ "kind": "connectRouting", "edgeId": "01ARZ3NDEKTSV4RRFFQ69G5FAD",
                "sourceNode": t1, "destinationNode": aux, "edgeKind": "SendToAux", "gainDb": 24.0001 }),
    ];
    for failing in &failing_ops {
        let response = call_tool(
            &mut fx.dispatcher,
            "yeban_edit_notes",
            json!({ "trackId": t1, "autoMerge": true, "ops": [ { "kind": "setTempo", "bpm": 93 }, failing ] }),
        );
        let error = &response["error"];
        assert!(
            error.is_object(),
            "expected error for {failing}: {response}"
        );
        assert_eq!(
            error["data"]["opIndex"], 1,
            "opIndex for {failing}: {error}"
        );
        assert_eq!(
            error["data"]["stateChanged"], false,
            "stateChanged for {failing}"
        );
    }
    // 第六类：removeTrack 与其它 op 同批（预校验）
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": t1, "autoMerge": true, "ops": [
            { "kind": "setTempo", "bpm": 93 },
            { "kind": "removeTrack", "trackId": t1 },
        ]}),
    );
    let error = &response["error"];
    assert_eq!(error["data"]["reason"], "removeTrackTakesNoOtherOps");
    assert_eq!(error["data"]["opIndex"], 1);

    // 失败的整批不落盘：setTempo 93 未生效，路由图未变。
    let queried = call_tool(
        &mut fx.dispatcher,
        "yeban_query_project",
        json!({ "fields": ["bpm", "tracks", "routing_graph"], "limit": 100 }),
    );
    assert_ne!(queried["data"]["project"]["bpm"].as_f64(), Some(93.0));
    assert!(queried["data"]["project"]["tracks"][&t1].is_object());
}

#[test]
fn multiselect_unknown_field_reports_one_deduplicated_fault() {
    let mut fx = fixture();
    let t1 = fx.track.clone();
    let t2 = fx.other_track.clone();
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "setTrackMute", "trackIds": [t1, t2], "muted": true },
        ]}),
    );
    let error = &response["error"];
    assert_eq!(error["data"]["reason"], "unknownFlagField", "{error}");
    assert_eq!(error["data"]["opIndex"], 0, "{error}");
    assert_eq!(error["data"]["batchField"], "trackIds", "{error}");
    assert_eq!(error["data"]["affectedIdCount"], 2, "{error}");
    assert_eq!(
        error["data"]["affectedIdsSample"],
        json!([t1, t2]),
        "both affected ids are named once: {error}"
    );
    // 只有一条错误，绝不是两条字节相同的重复条目。
    assert!(error["data"].get("errorCount").is_none(), "{error}");
    assert!(
        response.get("errors").is_none(),
        "no duplicated top-level errors[]: {response}"
    );
}

#[test]
fn setparam_op_track_id_override_is_loud_and_names_applied_track() {
    let mut fx = fixture();
    let t1 = fx.track.clone();
    let t2 = fx.other_track.clone();
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": t1, "autoMerge": true, "ops": [
            { "kind": "setParam", "trackId": t2, "lane": "TrackVolume", "value": -33.0 },
        ]}),
    );
    assert_eq!(response["status"], "success", "{response}");
    let warnings = response["data"]["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("warnings array required: {response}"));
    let warning = warnings
        .iter()
        .find(|w| w["code"] == "trackIdOverride")
        .unwrap_or_else(|| panic!("trackIdOverride warning required: {response}"));
    assert_eq!(warning["opIndex"], 0, "{warning}");
    assert_eq!(warning["envelopeTrackId"], t1, "{warning}");
    assert_eq!(warning["appliedTrackId"], t2, "{warning}");
    let message = warning["message"].as_str().unwrap_or("");
    assert!(
        message.contains(&t2),
        "message names applied track: {message}"
    );
    // 覆盖是文档允许的逐条点名：t2 被改，t1 未动，且回执明确点名 t2。
    assert_eq!(track_volume(&mut fx.dispatcher, &t2), -33.0);
    assert_eq!(track_volume(&mut fx.dispatcher, &t1), -12.0);
}

#[test]
fn setparam_bogus_op_track_id_reports_the_actual_bad_value() {
    let mut fx = fixture();
    let t1 = fx.track.clone();
    // (a) 只有 op 级 trackId 且是坏 id：trackNotFound 的 received 报坏 id 本身。
    let bogus = "01ARZ3NDEKTSV4RRFFQ69G5FZZ";
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "setParam", "trackId": bogus, "lane": "TrackVolume", "value": -31.0 },
        ]}),
    );
    let error = &response["error"];
    assert_eq!(error["code"], "TRACK_NOT_FOUND", "{error}");
    assert_eq!(error["data"]["reason"], "trackNotFound", "{error}");
    assert_eq!(error["data"]["opIndex"], 0, "{error}");
    assert_eq!(error["data"]["field"], "ops[0].trackId", "{error}");
    assert_eq!(error["data"]["received"], bogus, "{error}");
    assert_eq!(error["data"]["trackId"], bogus, "{error}");
    // (b) 顶层有效 id + op 级坏 id：仍报 trackNotFound，但 received /
    // trackId 指向实际写错的 op 级 id，而不是顶层那条有效音轨。
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": t1, "autoMerge": true, "ops": [
            { "kind": "setParam", "trackId": bogus, "lane": "TrackVolume", "value": -31.0 },
        ]}),
    );
    let error = &response["error"];
    assert_eq!(error["code"], "TRACK_NOT_FOUND", "{error}");
    assert_eq!(error["data"]["reason"], "trackNotFound", "{error}");
    assert_eq!(error["data"]["opIndex"], 0, "{error}");
    assert_eq!(error["data"]["field"], "ops[0].trackId", "{error}");
    assert_eq!(error["data"]["received"], bogus, "{error}");
    assert_ne!(error["data"]["received"], t1, "{error}");
    assert_eq!(error["data"]["trackId"], bogus, "{error}");
    assert_eq!(track_volume(&mut fx.dispatcher, &t1), -12.0);
}

#[test]
fn setparam_multitrack_batch_without_top_level_track_id_still_works() {
    let mut fx = fixture();
    let t1 = fx.track.clone();
    let t2 = fx.other_track.clone();
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": [
            { "kind": "setParam", "trackId": t1, "lane": "TrackVolume", "value": -15.0 },
            { "kind": "setParam", "trackId": t2, "lane": "TrackVolume", "value": -18.0 },
        ]}),
    );
    assert_eq!(response["status"], "success", "{response}");
    assert_eq!(track_volume(&mut fx.dispatcher, &t1), -15.0);
    assert_eq!(track_volume(&mut fx.dispatcher, &t2), -18.0);
}
