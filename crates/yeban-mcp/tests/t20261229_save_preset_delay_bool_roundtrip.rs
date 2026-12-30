//! T-FIX-2020336 (ISS-MY8IEVHR-164E83): `save_preset` wrote
//! `delay.ping_pong` as a JSON boolean while the preset reader requires a
//! number, so the saved user preset was skipped by `list_presets` and
//! rejected as corrupt by `apply_preset`. The writer must emit the numeric
//! form and the reader must accept the legacy boolean form (applying it as
//! 1/0), including the other boolean-like delay switches.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::preset::{Preset, effect_param_pairs};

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

#[test]
fn save_list_apply_roundtrip_and_legacy_boolean_delay() {
    // Isolate the user preset library inside a scratch HOME/XDG tree.
    let scratch = std::env::temp_dir().join(format!(
        "yeban-2020336-{}-{}",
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

    let token = BearerToken::generate().token;
    let mut d = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let proj = scratch.join("roundtrip.yeban");
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "create": true, "path": proj.display().to_string(), "title": "Roundtrip" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");

    // hollow-lead carries delay.ping_pong = 1.0.
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": track_id,
            "presetId": "sys:yeban-synth:hollow-lead",
            "autoMerge": true
        }),
    );
    assert_eq!(applied["status"], "success", "apply hollow-lead: {applied}");

    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "PingPong Roundtrip", "scope": "track" }),
    );
    assert_eq!(saved["status"], "success", "save_preset: {saved}");
    let saved_id = saved["data"]["id"].as_str().expect("saved id").to_owned();
    let saved_path = saved["data"]["path"]
        .as_str()
        .expect("saved path")
        .to_owned();

    // Writer must emit the numeric form the reader accepts.
    let text = std::fs::read_to_string(&saved_path).expect("read saved preset");
    let doc: Value = serde_json::from_str(&text).expect("saved preset json");
    assert_eq!(
        doc["delay"]["ping_pong"].as_f64(),
        Some(1.0),
        "delay.ping_pong must be written numeric, got {} in {text}",
        doc["delay"]["ping_pong"]
    );

    // list must surface it (not skip it), apply must accept it.
    let listed = call_tool(&mut d, "yeban_list_presets", json!({ "kind": "user" }));
    assert_eq!(listed["status"], "success", "list_presets: {listed}");
    assert!(
        listed["data"]["presets"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == saved_id)),
        "saved preset missing from list: {listed}"
    );
    let reapplied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": track_id, "presetId": saved_id, "autoMerge": true }),
    );
    assert_eq!(
        reapplied["status"], "success",
        "apply saved preset: {reapplied}"
    );

    // Legacy file: boolean delay switches as written by the old writer.
    let mut legacy = doc.clone();
    legacy["delay"]["ping_pong"] = json!(true);
    legacy["delay"]["sync_enabled"] = json!(true);
    legacy["delay"]["sync_dotted"] = json!(false);
    std::fs::write(
        &saved_path,
        serde_json::to_string_pretty(&legacy).expect("legacy json"),
    )
    .expect("write legacy preset");

    // Reader accepts it and flattening for apply yields 1/0, not a drop.
    let parsed = Preset::parse(&std::fs::read(&saved_path).expect("read legacy preset"))
        .expect("legacy boolean delay preset must parse");
    let pairs = effect_param_pairs("delay", parsed.delay.as_ref().expect("delay section"));
    let value_of = |name: &str| {
        pairs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
            .unwrap_or_else(|| panic!("{name} missing from apply pairs {pairs:?}"))
    };
    assert_eq!(value_of("delay_ping_pong"), 1.0);
    assert_eq!(value_of("delay_sync_enabled"), 1.0);
    assert_eq!(value_of("delay_sync_dotted"), 0.0);

    // A genuinely corrupt sibling is skipped WITH a reason, not bare name.
    let broken_path = std::path::Path::new(&saved_path)
        .parent()
        .expect("preset dir")
        .join("broken-2020336.json");
    std::fs::write(&broken_path, "{ not json").expect("write broken preset");

    let listed = call_tool(&mut d, "yeban_list_presets", json!({ "kind": "user" }));
    assert!(
        listed["data"]["presets"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == saved_id)),
        "legacy preset missing from list: {listed}"
    );
    let skipped = listed["data"]["skipped"]
        .as_array()
        .expect("skipped array")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    assert!(
        skipped
            .iter()
            .any(|entry| entry.contains("broken-2020336.json") && entry.len() > 25),
        "skipped must carry the failure reason, got {skipped:?}"
    );

    let reapplied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({ "trackId": track_id, "presetId": saved_id, "autoMerge": true }),
    );
    assert_eq!(
        reapplied["status"], "success",
        "apply legacy preset: {reapplied}"
    );

    let _ = std::fs::remove_dir_all(&scratch);
}
