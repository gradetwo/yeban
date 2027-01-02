//! T-FIX-2020346: duplicate-name guards must judge the batch final state.
//! Same-batch renames to one new name reject atomically; swaps succeed;
//! addTrack/setSection collisions in one batch reject with the same reasons.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn edit(dispatcher: &mut Dispatcher, ops: Vec<Value>) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "autoMerge": true, "ops": ops }),
    )
}

fn open_scratch(dispatcher: &mut Dispatcher, tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "yeban_batch_dup_{tag}_{}_{}.yeban",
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

fn snapshot(dispatcher: &mut Dispatcher) -> Value {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "sections"], "limit": 1000 }),
    );
    assert_eq!(q["status"], "success", "query: {q}");
    json!({
        "revision": q["data"]["snapshotRevision"],
        "tracks": q["data"]["project"]["tracks"],
        "sections": q["data"]["project"]["sections"],
    })
}

fn track_name(snap: &Value, id: &str) -> Value {
    snap["tracks"][id]["name"].clone()
}

fn add_track(id: &str, name: &str) -> Value {
    json!({ "kind": "addTrack", "trackId": id, "name": name, "trackKind": "Midi" })
}

fn rename(id: &str, name: &str) -> Value {
    json!({ "kind": "setTrackName", "trackId": id, "name": name })
}

#[test]
fn batch_track_name_final_state() {
    let mut d = new_dispatcher();
    let path = open_scratch(&mut d, "tracks");
    let a = EntityId::new().to_canonical_string();
    let b = EntityId::new().to_canonical_string();
    let added = edit(&mut d, vec![add_track(&a, "Alpha"), add_track(&b, "Beta")]);
    assert_eq!(added["status"], "success", "add tracks: {added}");

    // Two renames to the same previously-unused name: loud atomic reject.
    let before = snapshot(&mut d);
    let rejected = edit(&mut d, vec![rename(&a, "Shared"), rename(&b, "Shared")]);
    assert_eq!(rejected["isError"], true, "same new name: {rejected}");
    assert_eq!(
        rejected["error"]["data"]["reason"], "duplicateTrackName",
        "{rejected}"
    );
    assert_eq!(rejected["error"]["data"]["opIndex"], 1, "{rejected}");
    assert_eq!(rejected["error"]["data"]["name"], "Shared", "{rejected}");
    let named = [
        rejected["error"]["data"]["existingTrackId"].as_str(),
        rejected["error"]["data"]["trackId"].as_str(),
    ];
    assert!(
        named.contains(&Some(a.as_str())) && named.contains(&Some(b.as_str())),
        "both conflicting track ids named: {rejected}"
    );
    assert_eq!(snapshot(&mut d), before, "atomic: names+revision unchanged");

    // Swap succeeds: final state has no duplicates.
    let swapped = edit(&mut d, vec![rename(&a, "Beta"), rename(&b, "Alpha")]);
    assert_eq!(swapped["status"], "success", "swap: {swapped}");
    let snap = snapshot(&mut d);
    assert_eq!(track_name(&snap, &a), "Beta");
    assert_eq!(track_name(&snap, &b), "Alpha");

    // Single rename onto an existing name still rejects (no regression).
    let before = snapshot(&mut d);
    let rejected = edit(&mut d, vec![rename(&a, "Alpha")]);
    assert_eq!(rejected["isError"], true, "existing name: {rejected}");
    assert_eq!(
        rejected["error"]["data"]["reason"], "duplicateTrackName",
        "{rejected}"
    );
    assert_eq!(snapshot(&mut d), before);

    // addTrack + rename collision, both orders, and two addTracks.
    let c = EntityId::new().to_canonical_string();
    for ops in [
        vec![add_track(&c, "Gamma"), rename(&a, "Gamma")],
        vec![rename(&a, "Gamma"), add_track(&c, "Gamma")],
        vec![
            add_track(&c, "Gamma"),
            add_track(&EntityId::new().to_canonical_string(), "Gamma"),
        ],
    ] {
        let before = snapshot(&mut d);
        let rejected = edit(&mut d, ops);
        assert_eq!(rejected["isError"], true, "addTrack collision: {rejected}");
        assert_eq!(
            rejected["error"]["data"]["reason"], "duplicateTrackName",
            "{rejected}"
        );
        assert_eq!(snapshot(&mut d), before, "atomic addTrack collision");
    }

    // create:true batch: a rename colliding with an existing track's name
    // must reject atomically. Cross-track renames cannot ride on an envelope
    // trackId: ops[].trackId must match it (trackIdConflict).
    let before = snapshot(&mut d);
    let rejected = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": a,
            "create": true,
            "clipName": "DupClip",
            "autoMerge": true,
            "ops": [
                { "kind": "addNotes", "notes": [{ "startTick": 0, "pitch": 60, "durationTicks": 120 }] },
                rename(&a, "Alpha"),
            ]
        }),
    );
    assert_eq!(rejected["isError"], true, "create duplicate: {rejected}");
    assert_eq!(
        rejected["error"]["data"]["reason"], "duplicateTrackName",
        "{rejected}"
    );
    assert_eq!(snapshot(&mut d), before, "atomic create duplicate");

    let created = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": a,
            "create": true,
            "clipName": "SwapClip",
            "autoMerge": true,
            "ops": [
                { "kind": "addNotes", "notes": [{ "startTick": 0, "pitch": 60, "durationTicks": 120 }] },
                rename(&a, "Created"),
            ]
        }),
    );
    assert_eq!(created["status"], "success", "create rename: {created}");
    let snap = snapshot(&mut d);
    assert_eq!(track_name(&snap, &a), "Created");
    assert_eq!(track_name(&snap, &b), "Alpha");

    let closed = call_tool(&mut d, "yeban_close_project", json!({}));
    assert_ne!(closed["isError"], true, "close: {closed}");
    let _ = std::fs::remove_file(path);
}

fn section(id: &str, name: &str) -> Value {
    json!({ "kind": "setSection", "section": { "sectionId": id, "name": name } })
}

#[test]
fn batch_section_name_final_state() {
    let mut d = new_dispatcher();
    let path = open_scratch(&mut d, "sections");
    let s1 = EntityId::new().to_canonical_string();
    let s2 = EntityId::new().to_canonical_string();
    let created = edit(
        &mut d,
        vec![
            json!({ "kind": "setSection", "section": {
                "sectionId": s1, "create": true, "name": "Intro",
                "startTick": 0, "endTick": 960 } }),
            json!({ "kind": "setSection", "section": {
                "sectionId": s2, "create": true, "name": "Verse",
                "startTick": 960, "endTick": 1920 } }),
        ],
    );
    assert_eq!(created["status"], "success", "create sections: {created}");

    let before = snapshot(&mut d);
    let rejected = edit(&mut d, vec![section(&s1, "Shared"), section(&s2, "Shared")]);
    assert_eq!(rejected["isError"], true, "same new name: {rejected}");
    assert_eq!(
        rejected["error"]["data"]["reason"], "duplicateSectionName",
        "{rejected}"
    );
    assert_eq!(rejected["error"]["data"]["opIndex"], 1, "{rejected}");
    assert_eq!(snapshot(&mut d), before, "atomic section duplicate");

    let swapped = edit(&mut d, vec![section(&s1, "Verse"), section(&s2, "Intro")]);
    assert_eq!(swapped["status"], "success", "section swap: {swapped}");
    let snap = snapshot(&mut d);
    assert_eq!(snap["sections"][&s1]["name"], "Verse");
    assert_eq!(snap["sections"][&s2]["name"], "Intro");

    // Create + rename collision in one batch.
    let s3 = EntityId::new().to_canonical_string();
    let before = snapshot(&mut d);
    let rejected = edit(
        &mut d,
        vec![
            json!({ "kind": "setSection", "section": {
                "sectionId": s3, "create": true, "name": "Bridge",
                "startTick": 1920, "endTick": 2880 } }),
            section(&s1, "Bridge"),
        ],
    );
    assert_eq!(rejected["isError"], true, "create+rename: {rejected}");
    assert_eq!(
        rejected["error"]["data"]["reason"], "duplicateSectionName",
        "{rejected}"
    );
    assert_eq!(snapshot(&mut d), before, "atomic section create+rename");

    let closed = call_tool(&mut d, "yeban_close_project", json!({}));
    assert_ne!(closed["isError"], true, "close: {closed}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn rename_512_tracks_batch_timing() {
    let mut d = new_dispatcher();
    let path = open_scratch(&mut d, "rename512");
    let ids: Vec<String> = (0..512)
        .map(|_| EntityId::new().to_canonical_string())
        .collect();
    let adds: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| add_track(id, &format!("T{i:03}")))
        .collect();
    let added = edit(&mut d, adds);
    assert_eq!(added["status"], "success", "add 512: {added}");
    let renames: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| rename(id, &format!("R{i:03}")))
        .collect();
    let start = std::time::Instant::now();
    let renamed = edit(&mut d, renames);
    let elapsed = start.elapsed();
    assert_eq!(renamed["status"], "success", "rename 512: {renamed}");
    println!("rename512 batch edit elapsed: {elapsed:?}");

    let closed = call_tool(&mut d, "yeban_close_project", json!({}));
    assert_ne!(closed["isError"], true, "close: {closed}");
    let _ = std::fs::remove_file(path);
}
