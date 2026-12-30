//! T-66 (ISS-MY81F3LU-00DAF3): creation paths must share the rename name
//! guard. `edit_notes create:true` clipName, `insertDevice` device name and
//! `yeban_save_preset` name silently accepted empty / whitespace-only /
//! control / zero-width names (empty clipName was silently renamed "Clip")
//! while `setClipName` / `setDeviceName` reject the same strings with
//! `parameterMustBeNonEmpty`. Explicit bad names must now fail loudly on
//! creation too; an absent clipName still defaults to "Clip", and
//! legitimate CJK/emoji/path-separator names stay verbatim.

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    domain::execute(domain, &call).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn assert_name_rejected(value: &Value, what: &str) {
    assert_eq!(
        value["status"],
        json!("error"),
        "{what} must reject: {value}"
    );
    assert_eq!(
        value["error"]["data"]["reason"],
        json!("parameterMustBeNonEmpty"),
        "{what} must share the rename guard reason: {value}"
    );
}

const BAD_NAMES: &[&str] = &[
    "",
    "  ",
    "a\nb",
    "a\0b",
    "a\tb",
    "a\u{202e}b",
    "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
];

#[test]
fn create_paths_share_rename_name_guard() {
    // Isolate the user preset library inside a scratch HOME/XDG tree.
    let scratch = std::env::temp_dir().join(format!(
        "yeban-t66-{}-{}",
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

    let proj = scratch.join("t66.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seed track")
        .clone();

    // 1) Clip creation: explicit bad clipName rejects like setClipName.
    for (i, bad) in BAD_NAMES.iter().enumerate() {
        let rejected = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "create": true,
                "clipId": format!("01J8ZQ000000000000000000C{i}"),
                "clipName": bad,
                "autoMerge": true,
                "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480 } }]
            }),
        );
        assert_name_rejected(&rejected, &format!("create clipName {bad:?}"));
    }
    // Non-string clipName must not silently fall back to the default name
    // (rejected at ToolCall parsing or as a domain error, never accepted).
    let non_string = json!({
        "trackId": track_id, "create": true, "clipName": 42, "autoMerge": true,
        "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480 } }]
    });
    match ToolCall::from_params(Some(
        &json!({ "name": "yeban_edit_notes", "arguments": non_string }),
    )) {
        Err(_) => {}
        Ok(call) => {
            let rejected = domain::execute(&mut domain, &call).expect("execute tool");
            assert_eq!(
                rejected["status"],
                json!("error"),
                "clipName 42: {rejected}"
            );
        }
    }

    // Absent clipName still defaults to "Clip" (explicit null is rejected
    // at ToolCall parsing, like other non-string values); a legitimate
    // CJK/emoji/path-separator name is stored verbatim.
    assert!(
        ToolCall::from_params(Some(&json!({
            "name": "yeban_edit_notes",
            "arguments": { "trackId": track_id, "create": true, "clipName": null, "ops": [] }
        })))
        .is_err(),
        "explicit null clipName must reject, not silently default"
    );
    for (clip_id, clip_name, expected, pitch) in [
        ("01J8ZQ000000000000000000D1", None, "Clip", 62),
        (
            "01J8ZQ000000000000000000D3",
            Some(json!("\u{7247}\u{6bb5}\u{1f3b8}/a")),
            "\u{7247}\u{6bb5}\u{1f3b8}/a",
            64,
        ),
    ] {
        let mut args = json!({
            "trackId": track_id, "create": true, "clipId": clip_id, "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 480 } }]
        });
        if let Some(name) = clip_name {
            args["clipName"] = name;
        }
        run_tool(&mut domain, "yeban_edit_notes", args);
        let pool = run_tool(
            &mut domain,
            "yeban_query_project",
            json!({ "fields": ["clip_pool"], "limit": 100 }),
        );
        assert_eq!(
            pool["project"]["clip_pool"][clip_id]["name"],
            json!(expected),
            "clip {clip_id} name"
        );
    }

    // 2) Device creation: insertDevice name rejects like setDeviceName.
    for bad in BAD_NAMES {
        let rejected = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id, "autoMerge": true,
                "ops": [{ "kind": "insertDevice",
                          "device": { "name": bad, "kind": "InternalEffect" } }]
            }),
        );
        assert_name_rejected(&rejected, &format!("insertDevice name {bad:?}"));
    }
    run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{ "kind": "insertDevice",
                      "device": { "name": "\u{5747}\u{8861}\u{5668} EQ", "kind": "InternalEffect" } }]
        }),
    );

    // 3) Preset creation: save_preset name shares the same guard (the empty
    // name already rejects at ToolCall parsing via minLength).
    for bad in BAD_NAMES {
        let args = json!({ "trackId": track_id, "name": bad, "scope": "track" });
        match ToolCall::from_params(Some(
            &json!({ "name": "yeban_save_preset", "arguments": args }),
        )) {
            Err(_) => assert!(
                bad.is_empty(),
                "only empty preset name parse-rejects: {bad:?}"
            ),
            Ok(call) => {
                let rejected = domain::execute(&mut domain, &call).expect("execute tool");
                assert_name_rejected(&rejected, &format!("save_preset name {bad:?}"));
            }
        }
    }
    let saved = run_tool(
        &mut domain,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "\u{6211}\u{7684}\u{9884}\u{5236} \u{1f3b8}", "scope": "track" }),
    );
    assert_eq!(
        saved["name"],
        json!("\u{6211}\u{7684}\u{9884}\u{5236} \u{1f3b8}"),
        "saved: {saved}"
    );

    let _ = std::fs::remove_dir_all(&scratch);
}
