//! T-FIX-2021136 (ISS-MYC7AVNU-7F9B3D): saving `scope: "track"` from a
//! preset-bypassed track used to silently capture an empty chain and, with
//! `overwrite: true`, destroy a good non-empty user preset. Saving must
//! refuse loudly with `presetBypassed` / `emptyChain` disclosure, leave the
//! existing preset bytes untouched, and still allow normal saves after
//! un-bypass. Instrument-scope saves on a bypassed track remain loud too.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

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
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn track_json(dispatcher: &mut Dispatcher, track_id: &str) -> Value {
    let query = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert_eq!(query["status"], json!("success"), "query tracks: {query}");
    query["data"]["project"]["tracks"][track_id].clone()
}

fn device_count(track: &Value) -> usize {
    track["devices"]
        .as_array()
        .map_or(0, |devices| devices.len())
}

fn assert_bypass_refusal(response: &Value, label: &str, overwrite: bool) {
    assert_eq!(
        response["status"],
        json!("error"),
        "{label} must refuse bypassed track-scope save: {response}"
    );
    let data = &response["error"]["data"];
    assert_eq!(
        data["reason"],
        json!("presetBypassed"),
        "{label} must name presetBypassed: {response}"
    );
    assert_eq!(
        data["code"],
        json!("presetBypassed"),
        "{label} must carry code presetBypassed: {response}"
    );
    assert_eq!(data["presetBypassed"], json!(true), "{label}: {response}");
    assert_eq!(data["emptyChain"], json!(true), "{label}: {response}");
    assert_eq!(data["scope"], json!("track"), "{label}: {response}");
    assert_eq!(data["overwrite"], json!(overwrite), "{label}: {response}");
    assert!(
        data["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("bypassed:false")),
        "{label} must explain recovery via un-bypass: {response}"
    );
}

#[test]
fn bypassed_track_save_preset_refuses_and_preserves_existing_preset() {
    let scratch = std::env::temp_dir().join(format!(
        "yeban-2021136-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let appdata = scratch.join("appdata");
    std::fs::create_dir_all(&appdata).expect("appdata dir");
    // SAFETY: this test binary contains a single test; no other thread
    // reads the environment concurrently.
    unsafe {
        std::env::set_var("HOME", &scratch);
        std::env::set_var("USERPROFILE", &scratch);
        std::env::set_var("XDG_DATA_HOME", scratch.join("xdg"));
        std::env::set_var("APPDATA", &appdata);
    }

    let mut d = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let project = scratch.join("bypass-save.yeban");
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "create": true, "path": project.display().to_string(), "title": "BypassSave" }),
    );
    assert_eq!(opened["status"], json!("success"), "open: {opened}");
    let query = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = query["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| *id != &master_id).cloned())
        .expect("non-master track");

    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": track_id,
            "presetId": "sys:yeban-synth:warm-analog-pad",
            "autoMerge": true
        }),
    );
    assert_eq!(applied["status"], json!("success"), "apply: {applied}");
    let good_count = device_count(&track_json(&mut d, &track_id));
    assert!(good_count > 0, "applied preset must populate devices");

    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "GoodPad", "scope": "track" }),
    );
    assert_eq!(saved["status"], json!("success"), "save GoodPad: {saved}");
    let good_id = saved["data"]["id"].as_str().expect("preset id").to_owned();
    let good_path = saved["data"]["path"]
        .as_str()
        .expect("preset path")
        .to_owned();
    let good_bytes = std::fs::read(&good_path).expect("read good preset");
    let good_doc: Value = serde_json::from_slice(&good_bytes).expect("parse good preset");
    assert!(
        good_doc["devices"]
            .as_array()
            .is_some_and(|devices| !devices.is_empty()),
        "good preset must capture non-empty device chain: {good_doc}"
    );

    let bypassed = call_tool(
        &mut d,
        "yeban_preset_bypass",
        json!({ "trackId": track_id, "bypassed": true, "autoMerge": true }),
    );
    assert_eq!(bypassed["status"], json!("success"), "bypass: {bypassed}");
    let bypass_track = track_json(&mut d, &track_id);
    assert_eq!(
        device_count(&bypass_track),
        0,
        "bypass must clear preset device chain: {bypass_track}"
    );

    let overwrite = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({
            "trackId": track_id,
            "name": "GoodPad",
            "scope": "track",
            "overwrite": true
        }),
    );
    assert_bypass_refusal(&overwrite, "overwrite while bypassed", true);
    let after_bytes = std::fs::read(&good_path).expect("re-read good preset");
    assert_eq!(
        after_bytes, good_bytes,
        "refused overwrite must leave GoodPad bytes untouched"
    );
    let after_doc: Value = serde_json::from_slice(&after_bytes).expect("parse preserved preset");
    assert_eq!(after_doc["id"], json!(good_id));
    assert!(
        after_doc["devices"]
            .as_array()
            .is_some_and(|devices| !devices.is_empty()),
        "refused overwrite must preserve good device chain: {after_doc}"
    );

    let fresh = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "EmptyWhileBypassed", "scope": "track" }),
    );
    assert_bypass_refusal(&fresh, "fresh name while bypassed", false);
    assert!(
        !std::path::Path::new(&scratch)
            .read_dir()
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .contains("EmptyWhileBypassed")),
        "refused fresh save must not create another preset"
    );

    let instrument = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "InstrumentWhileBypassed", "scope": "instrument" }),
    );
    assert_eq!(
        instrument["status"],
        json!("error"),
        "instrument-scope save while bypassed must stay loud: {instrument}"
    );

    let restored = call_tool(
        &mut d,
        "yeban_preset_bypass",
        json!({ "trackId": track_id, "bypassed": false, "autoMerge": true }),
    );
    assert_eq!(restored["status"], json!("success"), "unbypass: {restored}");
    assert_eq!(
        device_count(&track_json(&mut d, &track_id)),
        good_count,
        "un-bypass must restore the original device chain"
    );

    let saved_again = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "AfterRestore", "scope": "track" }),
    );
    assert_eq!(
        saved_again["status"],
        json!("success"),
        "normal track-scope save after un-bypass must still succeed: {saved_again}"
    );
    let restored_doc: Value = serde_json::from_str(
        &std::fs::read_to_string(saved_again["data"]["path"].as_str().expect("path"))
            .expect("read restored preset"),
    )
    .expect("parse restored preset");
    assert!(
        restored_doc["devices"]
            .as_array()
            .is_some_and(|devices| !devices.is_empty()),
        "post-un-bypass preset must capture the restored non-empty chain: {restored_doc}"
    );
}
