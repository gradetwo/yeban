//! T-FIX-2020449: muting a track that feeds sidechain keys silently stopped
//! ducking (the key tap sits after the source-level mute gate) with no
//! warning on connectRouting, setTrackMute or render. The chosen fix
//! discloses it loudly at all three surfaces with a `mutedSidechainKey`
//! warning naming the key track and how many sidechain edges it feeds.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-muted-sidechain-key-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Open a seeded project and return (key track, pad track) ids.
fn open_two_tracks(domain: &mut Domain, dir: &Path) -> (String, String) {
    let path = dir.join("proj.yeban");
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2 } }),
    );
    let q = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let non_master: Vec<String> = q["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    assert!(non_master.len() >= 2, "seed must give two tracks: {q}");
    (non_master[0].clone(), non_master[1].clone())
}

fn muted_key_warnings(data: &Value) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|w| w["code"] == json!("mutedSidechainKey"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn connect_sidechain(domain: &mut Domain, key: &str, pad: &str) -> Value {
    let edge_id = yeban_model::EntityId::new().to_canonical_string();
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "connectRouting",
                "edgeId": edge_id,
                "sourceNode": key,
                "destinationNode": pad,
                "edgeKind": "Sidechain",
            }],
        }),
    )
}

fn set_mute(domain: &mut Domain, track: &str, value: bool) -> Value {
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackMute", "trackId": track, "value": value }],
        }),
    )
}

#[test]
fn muting_sidechain_key_warns_on_edit_and_render_and_unmute_clears() {
    let dir = scratch_dir("edit-render");
    let mut domain = Domain::new();
    let (key, pad) = open_two_tracks(&mut domain, &dir);

    let connected = connect_sidechain(&mut domain, &key, &pad);
    assert!(
        muted_key_warnings(&connected).is_empty(),
        "audible key must not warn on connect: {connected}"
    );

    let muted = set_mute(&mut domain, &key, true);
    let warnings = muted_key_warnings(&muted);
    assert_eq!(
        warnings.len(),
        1,
        "muting a sidechain key track must warn on the edit receipt: {muted}"
    );
    assert_eq!(warnings[0]["trackId"], json!(key), "{warnings:?}");
    assert_eq!(warnings[0]["sidechainCount"], json!(1), "{warnings:?}");
    assert!(
        warnings[0]["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("sidechain")),
        "hint must explain the ducking consequence: {warnings:?}"
    );

    let out = dir.join("muted.wav");
    let rendered = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": out.to_string_lossy(), "format": "wav", "durationSeconds": 0.1 }),
    );
    assert_eq!(
        muted_key_warnings(&rendered).len(),
        1,
        "render with a muted sidechain key must warn: {rendered}"
    );

    let _ = set_mute(&mut domain, &key, false);
    let out2 = dir.join("unmuted.wav");
    let rendered2 = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": out2.to_string_lossy(), "format": "wav", "durationSeconds": 0.1 }),
    );
    assert!(
        muted_key_warnings(&rendered2).is_empty(),
        "unmuted key must not warn on render: {rendered2}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn connecting_sidechain_from_muted_source_warns_and_non_key_mute_does_not() {
    let dir = scratch_dir("connect");
    let mut domain = Domain::new();
    let (key, pad) = open_two_tracks(&mut domain, &dir);

    // Muting a track that feeds no sidechain yet: no warning.
    let muted = set_mute(&mut domain, &key, true);
    assert!(
        muted_key_warnings(&muted).is_empty(),
        "muting a non-key track must not warn: {muted}"
    );

    // Connecting it as a sidechain key while muted: warn at connect time.
    let connected = connect_sidechain(&mut domain, &key, &pad);
    let warnings = muted_key_warnings(&connected);
    assert_eq!(
        warnings.len(),
        1,
        "connecting a muted track as sidechain key must warn: {connected}"
    );
    assert_eq!(warnings[0]["trackId"], json!(key), "{warnings:?}");
    assert_eq!(warnings[0]["sidechainCount"], json!(1), "{warnings:?}");

    // Muting the destination (not a key source) must not warn.
    let pad_muted = set_mute(&mut domain, &pad, true);
    assert!(
        muted_key_warnings(&pad_muted).is_empty(),
        "muting the sidechain destination must not warn: {pad_muted}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
