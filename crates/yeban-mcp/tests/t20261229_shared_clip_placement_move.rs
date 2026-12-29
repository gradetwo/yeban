//! T-FIX-2020330: a clip shared by placements on several tracks must let
//! placement move/remove/resize resolve by project-wide unique placementId
//! without a top-level trackId; wrong explicit trackId must name actualTrackId.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-shared-clip-placement-{}-{}",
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

fn query_tracks(domain: &mut Domain) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    )["project"]
        .clone()
}

fn shared_placement(project: &Value, track: &str, clip_id: &str) -> String {
    project["tracks"][track]["clips"]
        .as_object()
        .unwrap_or_else(|| panic!("track {track} has no clips: {project}"))
        .iter()
        .find_map(|(placement_id, placement)| {
            (placement["clip_id"] == json!(clip_id)).then(|| placement_id.clone())
        })
        .unwrap_or_else(|| panic!("track {track} lacks placement for clip {clip_id}: {project}"))
}

#[test]
fn shared_clip_placement_edit_resolves_project_wide_by_placement_id() {
    let dir = scratch_dir();
    let path = dir.join("shared.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 4 } }),
    );
    let project = query_tracks(&mut domain);
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let mut tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    assert_eq!(tracks.len(), 4, "seed must create four tracks: {project}");

    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": tracks[0],
            "create": true,
            "clipName": "SharedClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 480, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    for (index, track) in tracks.iter().enumerate().skip(1) {
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "add", "startTick": 60 * index as u64, "durationTicks": 480 }
            }),
        );
    }
    let project = query_tracks(&mut domain);
    let mut placements: Vec<String> = tracks
        .iter()
        .map(|track| shared_placement(&project, track, &clip_id))
        .collect();
    placements.sort();
    placements.dedup();
    assert_eq!(
        placements.len(),
        4,
        "shared clip must have 4 distinct placements"
    );

    for (index, track) in tracks.iter().enumerate() {
        let project = query_tracks(&mut domain);
        let placement_id = shared_placement(&project, track, &clip_id);
        let target = 960 + 120 * index as u64;
        let _moved = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "move", "placementId": placement_id, "startTick": target }
            }),
        );
        let after = query_tracks(&mut domain);
        assert_eq!(
            after["tracks"][track]["clips"][&placement_id]["start_tick"],
            json!(target),
            "placement {placement_id} on track {track} did not move: {after}"
        );
    }

    {
        let project = query_tracks(&mut domain);
        let resize_track = &tracks[2];
        let placement_id = shared_placement(&project, resize_track, &clip_id);
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "resize", "placementId": placement_id, "durationTicks": 720 }
            }),
        );
        let after = query_tracks(&mut domain);
        assert_eq!(
            after["tracks"][resize_track]["clips"][&placement_id]["duration_ticks"],
            json!(720),
            "resize must hit placement on actual track: {after}"
        );
    }

    {
        let project = query_tracks(&mut domain);
        let remove_track = &tracks[3];
        let placement_id = shared_placement(&project, remove_track, &clip_id);
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "remove", "placementId": placement_id }
            }),
        );
        let after = query_tracks(&mut domain);
        assert!(
            after["tracks"][remove_track]["clips"]
                .as_object()
                .is_some_and(|clips| !clips.contains_key(&placement_id)),
            "remove must hit placement on actual track: {after}"
        );
        for other in &tracks[..3] {
            assert!(
                after["tracks"][other]["clips"]
                    .as_object()
                    .is_some_and(|clips| clips
                        .values()
                        .any(|placement| placement["clip_id"] == json!(clip_id))),
                "remove must not touch shared placement on other tracks: {after}"
            );
        }
    }

    {
        let project = query_tracks(&mut domain);
        let actual_track = &tracks[1];
        let placement_id = shared_placement(&project, actual_track, &clip_id);
        let wrong = run_result(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": tracks[0],
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [],
                "placement": { "kind": "move", "placementId": placement_id, "startTick": 4320 }
            }),
        );
        assert_eq!(wrong["status"], json!("error"), "{wrong}");
        let data = &wrong["error"]["data"];
        assert_eq!(data["reason"], json!("placementNotFound"), "{wrong}");
        assert_eq!(
            data["actualTrackId"],
            json!(actual_track),
            "placementNotFound must name actual track: {wrong}"
        );
        assert!(
            data["hint"].as_str().is_some_and(|hint| {
                hint.contains(actual_track.as_str()) && hint.contains("省略顶层")
            }),
            "hint must name actual track and suggest omitting top-level trackId: {wrong}"
        );
    }

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
