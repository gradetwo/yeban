//! T-FIX-2020345: `setTrackMute`/`setTrackSolo` on the Master bus must be
//! loudly rejected (single `trackId` and batch `trackIds`), atomically,
//! while normal/AuxReturn tracks keep working and a pre-existing Master
//! mute/solo can still be cleared with `value: false` (escape hatch).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

/// Full tool value (`status`/`data` or `status`/`error`), never panics on domain errors.
fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-master-mute-solo-guard-{tag}-{}-{}",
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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    master_id: String,
    track_id: String,
    other_track_id: String,
}

/// Seeded project: two normal tracks plus the Master bus track.
fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 2 } }),
    );
    let (master_id, mut tracks) = master_and_tracks(&mut domain);
    tracks.sort();
    assert_eq!(tracks.len(), 2, "seed must create two normal tracks");
    let (track_id, other_track_id) = (tracks[0].clone(), tracks[1].clone());
    Fixture {
        domain,
        dir,
        master_id,
        track_id,
        other_track_id,
    }
}

fn master_and_tracks(domain: &mut Domain) -> (String, Vec<String>) {
    let query = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let tracks = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    (master, tracks)
}

impl Fixture {
    fn flag(&mut self, track_id: &str, field: &str) -> bool {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["tracks"], "limit": 100 }),
        );
        query["project"]["tracks"][track_id][field]
            .as_bool()
            .unwrap_or_else(|| panic!("track {track_id} field {field} missing: {query}"))
    }

    fn edit(&mut self, top_track_id: &str, ops: Value) -> Value {
        run_result(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": top_track_id, "autoMerge": true, "ops": ops }),
        )
    }
}

/// Assert a loud Master-flag rejection with the machine-readable payload.
fn assert_master_rejection(result: &Value, reason: &str, kind: &str, master_id: &str) {
    assert_eq!(
        result["status"],
        json!("error"),
        "Master {kind} must be rejected, not silently applied: {result}"
    );
    let data = &result["error"]["data"];
    assert_eq!(data["reason"], json!(reason), "{result}");
    assert_eq!(data["kind"], json!(kind), "{result}");
    assert_eq!(data["trackId"], json!(master_id), "{result}");
    assert_eq!(data["masterBusTrackId"], json!(master_id), "{result}");
    assert_eq!(data["stateChanged"], json!(false), "{result}");
    assert!(
        data["hint"].as_str().is_some_and(|hint| !hint.is_empty()),
        "rejection must carry a fix hint: {result}"
    );
    assert!(
        data["opIndex"].as_u64().is_some(),
        "rejection must name the offending op index: {result}"
    );
}

#[test]
fn master_mute_and_solo_single_and_batch_are_loudly_rejected_atomically() {
    let mut fx = fixture("reject");
    assert!(!fx.flag(&fx.master_id.clone(), "mute"));
    assert!(!fx.flag(&fx.track_id.clone(), "mute"));
    let commits = fx.domain.commit_count();

    // Single form: envelope trackId is the Master bus.
    let result = fx.edit(
        &fx.master_id.clone(),
        json!([{ "kind": "setTrackMute", "value": true }]),
    );
    assert_master_rejection(
        &result,
        "masterBusTrackCannotBeMuted",
        "setTrackMute",
        &fx.master_id,
    );

    // Single form: per-op trackId is Master, read-back alias field `mute`.
    let result = fx.edit(
        &fx.track_id.clone(),
        json!([{ "kind": "setTrackMute", "trackId": fx.master_id, "mute": true }]),
    );
    assert_master_rejection(
        &result,
        "masterBusTrackCannotBeMuted",
        "setTrackMute",
        &fx.master_id,
    );

    // Single form: solo on Master.
    let result = fx.edit(
        &fx.master_id.clone(),
        json!([{ "kind": "setTrackSolo", "value": true }]),
    );
    assert_master_rejection(
        &result,
        "masterBusTrackCannotBeSoloed",
        "setTrackSolo",
        &fx.master_id,
    );

    // Batch form: Master mixed into `trackIds` rejects the whole batch;
    // the normal track in the same batch must stay unmuted.
    let result = fx.edit(
        &fx.track_id.clone(),
        json!([{ "kind": "setTrackMute",
                 "trackIds": [fx.track_id, fx.master_id], "value": true }]),
    );
    assert_master_rejection(
        &result,
        "masterBusTrackCannotBeMuted",
        "setTrackMute",
        &fx.master_id,
    );
    assert!(
        !fx.flag(&fx.track_id.clone(), "mute"),
        "batch rejection must be atomic: normal track mute changed"
    );

    // Batch form: solo with Master first.
    let result = fx.edit(
        &fx.track_id.clone(),
        json!([{ "kind": "setTrackSolo",
                 "trackIds": [fx.master_id, fx.other_track_id], "value": true }]),
    );
    assert_master_rejection(
        &result,
        "masterBusTrackCannotBeSoloed",
        "setTrackSolo",
        &fx.master_id,
    );
    assert!(!fx.flag(&fx.other_track_id.clone(), "solo"));

    // Mixed ops batch: a valid normal-track op before the Master op must
    // not be applied either (compile-time rejection, no partial apply).
    let result = fx.edit(
        &fx.track_id.clone(),
        json!([
            { "kind": "setTrackMute", "trackId": fx.track_id, "value": true },
            { "kind": "setTrackSolo", "trackId": fx.master_id, "value": true }
        ]),
    );
    assert_master_rejection(
        &result,
        "masterBusTrackCannotBeSoloed",
        "setTrackSolo",
        &fx.master_id,
    );
    assert_eq!(result["error"]["data"]["opIndex"], json!(1), "{result}");
    assert!(
        !fx.flag(&fx.track_id.clone(), "mute"),
        "mixed batch must be atomic: earlier normal op was applied"
    );

    // Nothing above touched Master or history.
    assert!(!fx.flag(&fx.master_id.clone(), "mute"));
    assert!(!fx.flag(&fx.master_id.clone(), "solo"));
    assert_eq!(
        fx.domain.commit_count(),
        commits,
        "rejected Master mute/solo must not grow history"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn normal_and_aux_return_mute_solo_still_work() {
    let mut fx = fixture("normal");
    let aux_id = "01J8ZQ000000000000000000AX";
    let added = fx.edit(
        &fx.track_id.clone(),
        json!([{ "kind": "addTrack", "name": "Aux",
                 "trackKind": "AuxReturn", "trackId": aux_id }]),
    );
    assert_eq!(added["status"], json!("success"), "addTrack Aux: {added}");

    // Batch mute+solo across a normal track and an AuxReturn track.
    let result = fx.edit(
        &fx.track_id.clone(),
        json!([
            { "kind": "setTrackMute", "trackIds": [fx.track_id, aux_id], "value": true },
            { "kind": "setTrackSolo", "trackIds": [fx.track_id, aux_id], "value": true }
        ]),
    );
    assert_eq!(result["status"], json!("success"), "{result}");
    assert!(fx.flag(&fx.track_id.clone(), "mute"));
    assert!(fx.flag(aux_id, "mute"));
    assert!(fx.flag(&fx.track_id.clone(), "solo"));
    assert!(fx.flag(aux_id, "solo"));

    // Clearing works the same way.
    let result = fx.edit(
        &fx.track_id.clone(),
        json!([
            { "kind": "setTrackMute", "trackIds": [fx.track_id, aux_id], "value": false },
            { "kind": "setTrackSolo", "trackIds": [fx.track_id, aux_id], "value": false }
        ]),
    );
    assert_eq!(result["status"], json!("success"), "{result}");
    assert!(!fx.flag(&fx.track_id.clone(), "mute"));
    assert!(!fx.flag(aux_id, "solo"));
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn preexisting_master_mute_and_solo_can_be_cleared() {
    // Legacy project whose Master bus already carries mute+solo (written
    // before the guard existed): `value: false` must remain an escape hatch.
    let dir = scratch_dir("legacy");
    let mut project = yeban_model::samples::demo_project();
    let master_id = project.master_bus_track_id;
    let master = project
        .tracks
        .get_mut(&master_id)
        .expect("demo master track");
    master.mute = true;
    master.solo = true;
    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = yeban_model::container::write_project_container(&project, &[], &assets)
        .expect("write legacy project");
    let path = dir.join("legacy.yeban");
    std::fs::write(&path, bytes).expect("save legacy project");

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    let (master_id, tracks) = master_and_tracks(&mut domain);
    let normal_id = tracks.first().expect("demo normal track").clone();
    let mut fx = Fixture {
        domain,
        dir: dir.clone(),
        master_id: master_id.clone(),
        track_id: normal_id.clone(),
        other_track_id: normal_id,
    };
    assert!(fx.flag(&master_id, "mute"), "fixture: Master starts muted");
    assert!(fx.flag(&master_id, "solo"), "fixture: Master starts soloed");

    // Clear mute (single form) and solo (batch form).
    let result = fx.edit(
        &master_id,
        json!([{ "kind": "setTrackMute", "value": false }]),
    );
    assert_eq!(
        result["status"],
        json!("success"),
        "unmute Master: {result}"
    );
    let result = fx.edit(
        &fx.track_id.clone(),
        json!([{ "kind": "setTrackSolo", "trackIds": [master_id], "value": false }]),
    );
    assert_eq!(
        result["status"],
        json!("success"),
        "unsolo Master: {result}"
    );
    assert!(!fx.flag(&master_id, "mute"));
    assert!(!fx.flag(&master_id, "solo"));

    // The guard is still on afterwards: re-muting Master is rejected.
    let result = fx.edit(
        &master_id,
        json!([{ "kind": "setTrackMute", "value": true }]),
    );
    assert_master_rejection(
        &result,
        "masterBusTrackCannotBeMuted",
        "setTrackMute",
        &master_id,
    );
    assert!(!fx.flag(&master_id, "mute"));
    let _ = std::fs::remove_dir_all(&dir);
}
