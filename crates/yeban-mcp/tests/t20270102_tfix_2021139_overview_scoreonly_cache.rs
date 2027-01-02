//! T-FIX-2021139 (ISS-MYC7AY6X-EDB33C): default `get_song_overview {}`
//! (`scoreOnly` defaults true) must use the same session cache semantics as
//! `scoreOnly:false`: first call cacheHit=false, same-session same-params
//! repeats cacheHit=true, and project edits invalidate the cached overview.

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

fn overview(dispatcher: &mut Dispatcher, args: Value, label: &str) -> Value {
    let resp = call_tool(dispatcher, "get_song_overview", args);
    assert_eq!(resp["status"], json!("success"), "{label}: {resp}");
    resp["data"].clone()
}

#[test]
fn default_score_only_overview_caches_and_invalidates_like_full_mode() {
    let scratch = std::env::temp_dir().join(format!(
        "yeban-2021139-{}-{}",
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
    d.domain_mut().install_real_providers();
    let project = scratch.join("overview-cache.yeban");
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "create": true, "path": project.display().to_string(), "title": "OverviewCache" }),
    );
    assert_eq!(opened["status"], json!("success"), "open: {opened}");

    let default_1 = overview(&mut d, json!({}), "default x1");
    let default_2 = overview(&mut d, json!({}), "default x2");
    let default_3 = overview(&mut d, json!({}), "default x3");
    assert_eq!(default_1["scoreOnly"], json!(true), "{default_1}");
    assert_eq!(default_1["cacheHit"], json!(false), "{default_1}");
    assert_eq!(default_2["cacheHit"], json!(true), "{default_2}");
    assert_eq!(default_3["cacheHit"], json!(true), "{default_3}");

    let explicit_1 = overview(
        &mut d,
        json!({ "scoreOnly": true, "resolution": "beat" }),
        "scoreOnly beat x1",
    );
    let explicit_2 = overview(
        &mut d,
        json!({ "scoreOnly": true, "resolution": "beat" }),
        "scoreOnly beat x2",
    );
    assert_eq!(explicit_1["cacheHit"], json!(false), "{explicit_1}");
    assert_eq!(explicit_2["cacheHit"], json!(true), "{explicit_2}");

    let full_1 = overview(&mut d, json!({ "scoreOnly": false }), "full x1");
    let full_2 = overview(&mut d, json!({ "scoreOnly": false }), "full x2");
    assert_eq!(full_1["scoreOnly"], Value::Null, "{full_1}");
    assert_eq!(full_1["cacheHit"], json!(false), "{full_1}");
    assert_eq!(full_2["cacheHit"], json!(true), "{full_2}");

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
    let edited = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackMute", "trackId": track_id, "value": true }]
        }),
    );
    assert_eq!(edited["status"], json!("success"), "mute edit: {edited}");
    let after_edit_1 = overview(&mut d, json!({}), "default after edit x1");
    let after_edit_2 = overview(&mut d, json!({}), "default after edit x2");
    assert_eq!(after_edit_1["cacheHit"], json!(false), "{after_edit_1}");
    assert_eq!(after_edit_2["cacheHit"], json!(true), "{after_edit_2}");
    assert_eq!(
        after_edit_1["song_meta"]["track_count"], default_1["song_meta"]["track_count"],
        "overview still valid after rename"
    );
}
