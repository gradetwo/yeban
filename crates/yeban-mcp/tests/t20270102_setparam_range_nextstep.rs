//! T-FIX-2020840 regressions (ISS-MYATL6HZ-450A5A / ISS-MYATKY6L-35DA7C):
//! setParam range rejections must disclose lane/min/max/received in both
//! detail and error.data, give a replayable clamped nextStep template,
//! and match across normal, dryRun and batch calls. Normal delta paths
//! clamp with disclosure (T-FIX-2020549); a rejected delta path (create)
//! gets a corrected delta template.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV: &str = "01J8ZQ000000000000000000DA";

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
    let response = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(&response).expect("serialize response")["result"].clone()
}

fn scratch_path(tag: &str) -> std::path::PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "yeban-setparam-range-{tag}-{}-{seq}.yeban",
        std::process::id()
    ))
}

fn open_track(dispatcher: &mut Dispatcher, tag: &str) -> String {
    let path = scratch_path(tag);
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

fn edit_ops(dispatcher: &mut Dispatcher, track: &str, ops: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": track, "autoMerge": true, "ops": ops }),
    )
}

fn edit_with(dispatcher: &mut Dispatcher, mut args: Value) -> Value {
    args["autoMerge"] = json!(true);
    call_tool(dispatcher, "yeban_edit_notes", args)
}

fn ok(response: &Value) {
    assert_eq!(
        response["status"],
        "success",
        "expected success: {}",
        &response.to_string()[..4000.min(response.to_string().len())]
    );
}

fn error_data(response: &Value) -> Value {
    assert_ne!(response["status"], "success", "expected error: {response}");
    response["error"]["data"].clone()
}

fn track_field(dispatcher: &mut Dispatcher, track: &str, field: &str) -> f64 {
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    queried["data"]["project"]["tracks"][track][field]
        .as_f64()
        .unwrap_or_else(|| panic!("missing {field}: {queried}"))
}

fn insert_filter(dispatcher: &mut Dispatcher, track: &str, cutoff: f64) {
    ok(&edit_ops(
        dispatcher,
        track,
        json!([{
            "kind": "insertDevice",
            "trackId": track,
            "device": {
                "deviceId": DEV,
                "name": "Filter",
                "kind": "InternalEffect",
                "params": [{ "name": "cutoff_hz", "value": cutoff }]
            }
        }]),
    ));
}

fn cutoff_hz(dispatcher: &mut Dispatcher, track: &str) -> f64 {
    let state = call_tool(
        dispatcher,
        "yeban_query_engine_state",
        json!({ "trackId": track }),
    );
    state["data"]["track"]["devices"]
        .as_array()
        .expect("devices array")
        .iter()
        .find(|device| device["deviceId"] == DEV)
        .unwrap_or_else(|| panic!("device missing: {state}"))["params"]
        .as_array()
        .expect("params array")
        .iter()
        .find(|param| param["name"] == "cutoff_hz")
        .unwrap_or_else(|| panic!("cutoff_hz missing: {state}"))["value"]
        .as_f64()
        .expect("cutoff_hz value")
}

fn assert_number(actual: &Value, expected: f64, what: &str) {
    let actual = actual
        .as_f64()
        .unwrap_or_else(|| panic!("{what} is not a number: {actual}"));
    assert!(
        (actual - expected).abs() < 1e-4,
        "{what}: {actual} != {expected}"
    );
}

fn assert_track_range_data(data: &Value, lane: &str, min: f64, max: f64, received: f64) {
    assert_eq!(data["reason"], "paramValueOutOfRange", "data: {data}");
    assert_eq!(data["field"], "value", "data: {data}");
    assert_eq!(data["lane"], lane, "data: {data}");
    assert_eq!(data["stateChanged"], false, "data: {data}");
    assert_number(&data["min"], min, "data.min");
    assert_number(&data["max"], max, "data.max");
    assert_number(&data["received"], received, "data.received");
    assert_number(&data["value"], received, "data.value");
    let detail = data["detail"].as_str().unwrap_or_default();
    let bounds = format!("{min}..={max}");
    assert!(
        detail.contains(&bounds) && detail.contains("实际收到"),
        "detail must disclose {bounds} and received value: {detail}"
    );
    let next = &data["nextStep"];
    assert_ne!(next["needsReplacement"], true, "nextStep: {next}");
    let action = next["action"].as_str().unwrap_or_default();
    assert!(
        action.contains("修正") && action.contains("合法区间"),
        "nextStep.action must explain corrected value and domain: {action}"
    );
}

#[test]
fn absolute_out_of_range_discloses_range_and_replays_next_step() {
    let mut dispatcher = new_dispatcher();
    let track = open_track(&mut dispatcher, "abs");

    let cases = [
        ("TrackVolume", 25.0, -60.0, 24.0, 24.0, "volume_db"),
        ("TrackVolume", -100.0, -60.0, 24.0, -60.0, "volume_db"),
        ("TrackPan", 1.5, -1.0, 1.0, 1.0, "pan"),
        ("TrackPan", -2.0, -1.0, 1.0, -1.0, "pan"),
    ];
    for (lane, bad, min, max, clamped, query_field) in cases {
        let response = edit_ops(
            &mut dispatcher,
            &track,
            json!([{ "kind": "setParam", "trackId": track, "lane": lane, "value": bad }]),
        );
        let data = error_data(&response);
        assert_track_range_data(&data, lane, min, max, bad);
        let next = &data["nextStep"];
        assert_number(
            &next["arguments"]["ops"][0]["value"],
            clamped,
            "nextStep ops[0].value",
        );
        assert_eq!(next["arguments"]["ops"][0]["lane"], lane);
        assert_eq!(next["arguments"]["ops"][0]["kind"], "setParam");
        let replay = call_tool(
            &mut dispatcher,
            "yeban_edit_notes",
            next["arguments"].clone(),
        );
        ok(&replay);
        assert_number(
            &json!(track_field(&mut dispatcher, &track, query_field)),
            clamped,
            query_field,
        );
    }

    insert_filter(&mut dispatcher, &track, 1000.0);
    let response = edit_ops(
        &mut dispatcher,
        &track,
        json!([{
            "kind": "setParam", "trackId": track, "lane": "DeviceParam",
            "deviceId": DEV, "paramName": "cutoff_hz", "value": 999_999.0
        }]),
    );
    let data = error_data(&response);
    assert_eq!(data["reason"], "deviceParamOutOfRange", "data: {data}");
    assert_eq!(data["field"], "value", "data: {data}");
    assert_number(&data["min"], 20.0, "data.min");
    assert_number(&data["max"], 20_000.0, "data.max");
    assert_number(&data["received"], 999_999.0, "data.received");
    let detail = data["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("20..=20000") && detail.contains("实际收到"),
        "device detail must disclose bounds: {detail}"
    );
    let next = &data["nextStep"];
    assert_ne!(next["needsReplacement"], true, "nextStep: {next}");
    assert_number(
        &next["arguments"]["ops"][0]["value"],
        20_000.0,
        "device nextStep value",
    );
    ok(&call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        next["arguments"].clone(),
    ));
    assert_number(
        &json!(cutoff_hz(&mut dispatcher, &track)),
        20_000.0,
        "cutoff_hz",
    );
}

#[test]
fn dry_run_and_batch_match_single_range_disclosure_and_templates() {
    let mut dispatcher = new_dispatcher();
    let track = open_track(&mut dispatcher, "modes");
    insert_filter(&mut dispatcher, &track, 1500.0);

    // dryRun: same range disclosure + replayable corrected template.
    let before_pan = track_field(&mut dispatcher, &track, "pan");
    let dry = edit_with(
        &mut dispatcher,
        json!({
            "dryRun": true, "trackId": track,
            "ops": [{ "kind": "setParam", "trackId": track, "lane": "TrackPan", "value": 2.0 }]
        }),
    );
    let data = error_data(&dry);
    assert_track_range_data(&data, "TrackPan", -1.0, 1.0, 2.0);
    let next = &data["nextStep"];
    assert_eq!(
        next["arguments"]["dryRun"], true,
        "dryRun preserved: {next}"
    );
    assert_number(&next["arguments"]["ops"][0]["value"], 1.0, "dryRun value");
    ok(&call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        next["arguments"].clone(),
    ));
    assert_eq!(
        track_field(&mut dispatcher, &track, "pan"),
        before_pan,
        "dryRun replay must not mutate state"
    );

    // Batch with a good sibling: one collected failure keeps full single shape.
    let batch = edit_ops(
        &mut dispatcher,
        &track,
        json!([
            { "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": -12.0 },
            { "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": 30.0 }
        ]),
    );
    let data = error_data(&batch);
    assert_eq!(data["reason"], "paramValueOutOfRange", "data: {data}");
    assert_eq!(data["field"], "value", "data: {data}");
    assert_eq!(data["lane"], "TrackVolume", "data: {data}");
    assert_eq!(data["opIndex"], 1, "data: {data}");
    assert_number(&data["min"], -60.0, "batch min");
    assert_number(&data["max"], 24.0, "batch max");
    assert_number(&data["received"], 30.0, "batch received");
    let detail = data["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("-60..=24") && detail.contains("实际收到"),
        "batch detail must disclose bounds: {detail}"
    );
    let next = &data["nextStep"];
    assert_ne!(next["needsReplacement"], true, "batch nextStep: {next}");
    assert_number(
        &next["arguments"]["ops"][1]["value"],
        24.0,
        "batch corrected",
    );
    assert_number(
        &next["arguments"]["ops"][0]["value"],
        -12.0,
        "batch sibling",
    );
    ok(&call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        next["arguments"].clone(),
    ));
    assert_number(
        &json!(track_field(&mut dispatcher, &track, "volume_db")),
        24.0,
        "volume_db",
    );

    // Batch with device absolute OOB at index 1.
    let batch_device = edit_ops(
        &mut dispatcher,
        &track,
        json!([
            { "kind": "setParam", "trackId": track, "lane": "TrackPan", "value": 0.25 },
            { "kind": "setParam", "trackId": track, "lane": "DeviceParam",
              "deviceId": DEV, "paramName": "cutoff_hz", "value": 999_999.0 }
        ]),
    );
    let data = error_data(&batch_device);
    assert_eq!(data["reason"], "deviceParamOutOfRange", "data: {data}");
    assert_eq!(data["opIndex"], 1, "data: {data}");
    assert_number(&data["min"], 20.0, "device batch min");
    assert_number(&data["max"], 20_000.0, "device batch max");
    assert_number(&data["received"], 999_999.0, "device batch received");
    let detail = data["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("20..=20000") && detail.contains("实际收到"),
        "device batch detail must disclose bounds: {detail}"
    );
    let next = &data["nextStep"];
    assert_ne!(
        next["needsReplacement"], true,
        "device batch nextStep: {next}"
    );
    assert_number(
        &next["arguments"]["ops"][1]["value"],
        20_000.0,
        "device corrected",
    );
    ok(&call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        next["arguments"].clone(),
    ));
    assert_number(
        &json!(cutoff_hz(&mut dispatcher, &track)),
        20_000.0,
        "cutoff_hz",
    );

    // Multiple failures keep per-entry range fields in the aggregate errors[].
    let multi = edit_ops(
        &mut dispatcher,
        &track,
        json!([
            { "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": 30.0 },
            { "kind": "setParam", "trackId": track, "lane": "TrackPan", "value": 2.0 },
            { "kind": "setParam", "trackId": track, "lane": "DeviceParam",
              "deviceId": DEV, "paramName": "cutoff_hz", "value": 999_999.0 }
        ]),
    );
    let data = error_data(&multi);
    assert_eq!(data["reason"], "opsValidationFailed", "data: {data}");
    let errors = data["errors"].as_array().expect("errors[]");
    assert_eq!(errors.len(), 3, "errors: {errors:?}");
    assert_eq!(errors[0]["reason"], "paramValueOutOfRange");
    assert_number(&errors[0]["min"], -60.0, "errors[0].min");
    assert_number(&errors[0]["max"], 24.0, "errors[0].max");
    assert_number(&errors[0]["received"], 30.0, "errors[0].received");
    assert_eq!(errors[1]["reason"], "paramValueOutOfRange");
    assert_number(&errors[1]["min"], -1.0, "errors[1].min");
    assert_number(&errors[1]["max"], 1.0, "errors[1].max");
    assert_number(&errors[1]["received"], 2.0, "errors[1].received");
    assert_eq!(errors[2]["reason"], "deviceParamOutOfRange");
    assert_number(&errors[2]["min"], 20.0, "errors[2].min");
    assert_number(&errors[2]["max"], 20_000.0, "errors[2].max");
    assert_number(&errors[2]["received"], 999_999.0, "errors[2].received");
    for entry in errors {
        let message = entry["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("合法范围"),
            "entry message must carry range: {entry}"
        );
    }
}

fn clamp_warnings(response: &Value) -> Vec<Value> {
    response["data"]["warnings"]
        .as_array()
        .or_else(|| response["data"]["preview"]["warnings"].as_array())
        .into_iter()
        .flatten()
        .filter(|warning| warning["code"] == "setParamDeltaClamped")
        .cloned()
        .collect()
}

#[test]
fn delta_clamps_on_edit_surfaces_and_rejected_create_delta_gets_corrected_template() {
    let mut dispatcher = new_dispatcher();
    let track = open_track(&mut dispatcher, "delta");
    ok(&edit_ops(
        &mut dispatcher,
        &track,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": -6.0 }]),
    ));

    // T-FIX-2020549 is landed: normal delta OOB clamps with disclosure.
    let clamped = edit_ops(
        &mut dispatcher,
        &track,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 100.0 }]),
    );
    ok(&clamped);
    let warnings = clamp_warnings(&clamped);
    assert_eq!(warnings.len(), 1, "clamp warnings: {warnings:?}");
    assert_eq!(warnings[0]["lane"], "TrackVolume");
    assert_eq!(warnings[0]["trackId"], track);
    assert_number(&warnings[0]["previousValue"], -6.0, "warning previousValue");
    assert_number(
        &warnings[0]["requestedValue"],
        94.0,
        "warning requestedValue",
    );
    assert_number(&warnings[0]["appliedValue"], 24.0, "warning appliedValue");
    assert_number(&warnings[0]["delta"], 100.0, "warning delta");
    assert_eq!(clamped["data"]["resolvedParams"][0]["clamped"], true);
    assert_number(
        &clamped["data"]["resolvedParams"][0]["appliedValue"],
        24.0,
        "echo appliedValue",
    );
    assert_number(
        &json!(track_field(&mut dispatcher, &track, "volume_db")),
        24.0,
        "volume_db",
    );

    // DryRun delta clamp echoes the clamp without mutating the project.
    ok(&edit_ops(
        &mut dispatcher,
        &track,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": -6.0 }]),
    ));
    let dry = edit_with(
        &mut dispatcher,
        json!({
            "dryRun": true, "trackId": track,
            "ops": [{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 100.0 }]
        }),
    );
    ok(&dry);
    assert_eq!(clamp_warnings(&dry).len(), 1, "dryRun clamp: {dry}");
    assert_number(
        &json!(track_field(&mut dispatcher, &track, "volume_db")),
        -6.0,
        "dryRun must not mutate volume_db",
    );

    // Batch delta clamp across TrackVolume/TrackPan/DeviceParam.
    insert_filter(&mut dispatcher, &track, 1500.0);
    let batch = edit_ops(
        &mut dispatcher,
        &track,
        json!([
            { "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 100.0 },
            { "kind": "setParam", "trackId": track, "lane": "TrackPan", "delta": 5.0 },
            { "kind": "setParam", "trackId": track, "lane": "DeviceParam",
              "deviceId": DEV, "paramName": "cutoff_hz", "delta": 999_999.0 }
        ]),
    );
    ok(&batch);
    let warnings = clamp_warnings(&batch);
    assert_eq!(warnings.len(), 3, "batch clamp warnings: {warnings:?}");
    assert_eq!(
        warnings
            .iter()
            .map(|w| w["appliedValue"].as_f64())
            .collect::<Vec<_>>(),
        vec![Some(24.0), Some(1.0), Some(20_000.0)],
        "warnings: {warnings:?}"
    );
    assert_eq!(
        batch["data"]["resolvedParams"].as_array().map(Vec::len),
        Some(3)
    );
    assert_number(
        &json!(track_field(&mut dispatcher, &track, "volume_db")),
        24.0,
        "volume_db",
    );
    assert_number(
        &json!(track_field(&mut dispatcher, &track, "pan")),
        1.0,
        "pan",
    );
    assert_number(
        &json!(cutoff_hz(&mut dispatcher, &track)),
        20_000.0,
        "cutoff_hz",
    );

    // Rejected delta path (create:true lacks the normal delta clamp) must
    // still disclose bounds and give a corrected delta template.
    let create_bad = edit_ops(
        &mut dispatcher,
        &track,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackPan", "delta": 5.0 }]),
    );
    ok(&create_bad);
    assert_number(
        &json!(track_field(&mut dispatcher, &track, "pan")),
        1.0,
        "pan clamped",
    );
    let mut reset_ops = edit_ops(
        &mut dispatcher,
        &track,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackPan", "value": 0.0 }]),
    );
    ok(&reset_ops);
    reset_ops = edit_ops(
        &mut dispatcher,
        &track,
        json!([{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "value": -6.0 }]),
    );
    ok(&reset_ops);
    let create_reject = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "create": true, "trackId": track, "autoMerge": true, "clipName": "Created",
            "ops": [{ "kind": "setParam", "trackId": track, "lane": "TrackVolume", "delta": 100.0 }]
        }),
    );
    let data = error_data(&create_reject);
    assert_eq!(data["reason"], "paramValueOutOfRange", "data: {data}");
    assert_eq!(data["field"], "delta", "data: {data}");
    assert_eq!(data["lane"], "TrackVolume", "data: {data}");
    assert_eq!(data["stateChanged"], false, "data: {data}");
    assert_number(&data["min"], -60.0, "create min");
    assert_number(&data["max"], 24.0, "create max");
    assert_number(&data["received"], 94.0, "create received");
    assert_number(&data["currentValue"], -6.0, "create currentValue");
    assert_number(&data["requestedDelta"], 100.0, "create requestedDelta");
    let detail = data["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("-60..=24") && detail.contains("当前值 -6") && detail.contains("delta 100"),
        "create rejection detail must disclose bounds and arithmetic: {detail}"
    );
    let next = &data["nextStep"];
    assert_ne!(next["needsReplacement"], true, "create nextStep: {next}");
    assert_number(
        &next["arguments"]["ops"][0]["delta"],
        30.0,
        "create corrected delta (24 - -6)",
    );
    let action = next["action"].as_str().unwrap_or_default();
    assert!(
        action.contains("修正") && action.contains("合法值域"),
        "create nextStep action: {action}"
    );
    ok(&call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        next["arguments"].clone(),
    ));
    assert_number(
        &json!(track_field(&mut dispatcher, &track, "volume_db")),
        24.0,
        "volume_db",
    );
}
