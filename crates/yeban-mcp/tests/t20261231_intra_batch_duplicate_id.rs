//! T-FIX-2020599 (ISS-MYA2C3P6-161EEF): intra-batch duplicate-id errors
//! must attribute the duplicate correctly. `addNotes`/`addChord` name the
//! offending element (`notes[i]` plus `noteIndex`), every kind whose
//! holder was created earlier in the same call says so instead of
//! claiming a pre-existing entity holds the id, and the `setScene`
//! duplicate carries `opIndex` like its siblings.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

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
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn fresh_id() -> String {
    EntityId::new().to_canonical_string()
}

/// Demo project: returns (track_id, clip_id) for a placed MIDI clip.
fn demo_source(dispatcher: &mut Dispatcher) -> (String, String) {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success", "open demo failed: {opened}");
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let tracks = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object");
    for (id, track) in tracks {
        if id.as_str() == master_id {
            continue;
        }
        if let Some(clips) = track["clips"].as_object()
            && let Some((_, placement)) = clips.iter().next()
            && let Some(clip_id) = placement["clip_id"].as_str()
        {
            return (id.clone(), clip_id.to_owned());
        }
    }
    panic!("no track with clip in demo");
}

fn open_scratch(dispatcher: &mut Dispatcher, tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "yeban_intra_batch_dup_{tag}_{}_{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 0 }
        }),
    );
    assert_eq!(opened["status"], "success", "create scratch: {opened}");
    path
}

fn edit(dispatcher: &mut Dispatcher, args: Value) -> Value {
    call_tool(dispatcher, "yeban_edit_notes", args)
}

fn error_data(resp: &Value) -> Value {
    assert_eq!(resp["isError"], true, "must reject: {resp}");
    resp["error"]["data"].clone()
}

fn detail(data: &Value) -> &str {
    data["detail"].as_str().expect("detail string")
}

fn note(id: &str, start_tick: u64, pitch: u64) -> Value {
    json!({ "id": id, "startTick": start_tick, "pitch": pitch, "durationTicks": 240 })
}

#[test]
fn add_notes_and_chord_duplicates_name_element_and_same_call_holder() {
    let mut d = new_dispatcher();
    let (track_id, clip_id) = demo_source(&mut d);
    let n = fresh_id();
    let m = fresh_id();

    // Duplicate is notes[2] against notes[0] of the same op; nobody held
    // the id before this call.
    let resp = edit(
        &mut d,
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{ "kind": "addNotes", "notes": [
                note(&n, 0, 60), note(&m, 960, 62), note(&n, 1920, 64),
            ]}]
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["opIndex"], 0, "{resp}");
    assert_eq!(data["field"], "noteId", "{resp}");
    assert_eq!(data["noteIndex"], 2, "element index named: {resp}");
    assert_eq!(data["holderOrigin"], "sameCall", "{resp}");
    assert!(detail(&data).contains("notes[2]"), "{resp}");
    assert!(detail(&data).contains("同一次调用"), "{resp}");
    assert!(!detail(&data).contains("别的实体占用"), "{resp}");

    // addChord duplicate at notes[1] attributes the same way.
    let c = fresh_id();
    let resp = edit(
        &mut d,
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{ "kind": "addChord", "notes": [
                note(&c, 0, 60), note(&c, 0, 64),
            ]}]
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["opIndex"], 0, "{resp}");
    assert_eq!(data["noteIndex"], 1, "{resp}");
    assert_eq!(data["holderOrigin"], "sameCall", "{resp}");
    assert!(detail(&data).contains("notes[1]"), "{resp}");
    assert!(!detail(&data).contains("别的实体占用"), "{resp}");
}

#[test]
fn add_notes_preexisting_holder_keeps_wording_and_names_element() {
    let mut d = new_dispatcher();
    let (track_id, clip_id) = demo_source(&mut d);
    let existing = fresh_id();
    let added = edit(
        &mut d,
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{ "kind": "addNotes", "notes": [note(&existing, 0, 60)] }]
        }),
    );
    assert_eq!(added["status"], "success", "seed note: {added}");

    let resp = edit(
        &mut d,
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [{ "kind": "addNotes", "notes": [
                note(&fresh_id(), 960, 62), note(&existing, 1920, 64),
            ]}]
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["opIndex"], 0, "{resp}");
    assert_eq!(data["noteIndex"], 1, "{resp}");
    assert_eq!(data["holderOrigin"], "preExisting", "{resp}");
    assert!(detail(&data).contains("notes[1]"), "{resp}");
    assert!(detail(&data).contains("别的实体占用"), "{resp}");
}

#[test]
fn structural_duplicates_name_same_call_holder() {
    let mut d = new_dispatcher();
    let path = open_scratch(&mut d, "structural");

    // addTrack twice with one fresh trackId.
    let track = fresh_id();
    let resp = edit(
        &mut d,
        json!({ "autoMerge": true, "ops": [
            { "kind": "addTrack", "trackId": track, "name": "One", "trackKind": "Midi" },
            { "kind": "addTrack", "trackId": track, "name": "Two", "trackKind": "Midi" },
        ]}),
    );
    let data = error_data(&resp);
    assert_eq!(data["opIndex"], 1, "{resp}");
    assert_eq!(data["field"], "trackId", "{resp}");
    assert_eq!(data["holderOrigin"], "sameCall", "{resp}");
    assert!(detail(&data).contains("同一次调用"), "{resp}");
    assert!(!detail(&data).contains("别的实体占用"), "{resp}");

    // insertDevice twice with one fresh deviceId on a track created in
    // an earlier call.
    let host = fresh_id();
    let added = edit(
        &mut d,
        json!({ "autoMerge": true, "ops": [
            { "kind": "addTrack", "trackId": host, "name": "Host", "trackKind": "Midi" },
        ]}),
    );
    assert_eq!(added["status"], "success", "host track: {added}");
    let device = fresh_id();
    let insert = |name: &str| {
        json!({ "kind": "insertDevice", "trackId": host,
            "device": { "deviceId": device, "name": name,
                        "kind": "InternalEffect", "bypassed": false,
                        "latencySamples": 0, "params": [] } })
    };
    let resp = edit(
        &mut d,
        json!({ "autoMerge": true, "ops": [insert("First"), insert("Second")] }),
    );
    let data = error_data(&resp);
    assert_eq!(data["opIndex"], 1, "{resp}");
    assert_eq!(data["field"], "deviceId", "{resp}");
    assert_eq!(data["holderOrigin"], "sameCall", "{resp}");
    assert!(!detail(&data).contains("别的实体占用"), "{resp}");

    // setSection create twice with one fresh sectionId.
    let section = fresh_id();
    let create_section = |name: &str| {
        json!({ "kind": "setSection", "section": {
            "sectionId": section, "create": true, "name": name,
            "startTick": 0, "endTick": 960 } })
    };
    let resp = edit(
        &mut d,
        json!({ "autoMerge": true, "ops": [create_section("Intro"), create_section("Again")] }),
    );
    let data = error_data(&resp);
    assert_eq!(data["opIndex"], 1, "{resp}");
    assert_eq!(data["reason"], "sectionAlreadyExists", "{resp}");
    assert_eq!(data["holderOrigin"], "sameCall", "{resp}");
    assert!(detail(&data).contains("同一次调用"), "{resp}");
    assert!(!detail(&data).contains("工程里已经有身份"), "{resp}");

    let _ = std::fs::remove_file(path);
}

#[test]
fn duplicate_clip_and_set_scene_duplicates_are_attributed() {
    // duplicateClip twice with one fresh newClipId.
    let mut d = new_dispatcher();
    let (track_id, clip_id) = demo_source(&mut d);
    let copy = fresh_id();
    let resp = edit(
        &mut d,
        json!({
            "autoMerge": true, "trackId": track_id, "clipId": clip_id,
            "ops": [
                { "kind": "duplicateClip", "newClipId": copy, "name": "copy-a" },
                { "kind": "duplicateClip", "newClipId": copy, "name": "copy-b" },
            ]
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["opIndex"], 1, "{resp}");
    assert_eq!(data["reason"], "clipAlreadyExists", "{resp}");
    assert_eq!(data["holderOrigin"], "sameCall", "{resp}");
    assert!(detail(&data).contains("同一次调用"), "{resp}");
    assert!(!detail(&data).contains("片段池里已经有身份"), "{resp}");

    // setScene create twice with one fresh sceneId carries opIndex.
    let mut d = new_dispatcher();
    let path = open_scratch(&mut d, "scene");
    let scene = fresh_id();
    let create_scene = |name: &str| {
        json!({ "kind": "setScene", "scene": {
            "sceneId": scene, "create": true, "name": name } })
    };
    let resp = edit(
        &mut d,
        json!({ "autoMerge": true, "ops": [create_scene("A"), create_scene("B")] }),
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "duplicateSceneTarget", "{resp}");
    assert_eq!(data["opIndex"], 1, "{resp}");
    assert_eq!(data["firstOpIndex"], 0, "{resp}");
    assert_eq!(data["field"], "sceneId", "{resp}");
    assert!(detail(&data).contains("同一次调用"), "{resp}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn create_clip_add_notes_duplicate_names_element() {
    let mut d = new_dispatcher();
    let path = open_scratch(&mut d, "create");
    let track = fresh_id();
    let added = edit(
        &mut d,
        json!({ "autoMerge": true, "ops": [
            { "kind": "addTrack", "trackId": track, "name": "Host", "trackKind": "Midi" },
        ]}),
    );
    assert_eq!(added["status"], "success", "host track: {added}");
    let n = fresh_id();
    let resp = edit(
        &mut d,
        json!({
            "autoMerge": true, "trackId": track, "create": true,
            "clipId": fresh_id(),
            "ops": [{ "kind": "addNotes", "notes": [
                note(&n, 0, 60), note(&fresh_id(), 960, 62), note(&n, 1920, 64),
            ]}]
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["opIndex"], 0, "{resp}");
    assert_eq!(data["noteIndex"], 2, "{resp}");
    assert!(detail(&data).contains("notes[2]"), "{resp}");
    let _ = std::fs::remove_file(path);
}
