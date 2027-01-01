//! Regression tests for Wave 6A MCP batch ops & async/lazy optimizations (P2-4, P2-2).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn run_preview(domain: &Domain, name: &str, args: Value) -> Value {
    domain::preview(domain, &call(name, args)).expect("preview tool")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wave6a-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_seeded_multi(tag: &str, tracks: usize) -> (Domain, PathBuf, Vec<(String, String)>) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": tracks } }),
    );
    let q = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = q["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut list: Vec<(String, String)> = q["project"]["tracks"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(id, _)| id.as_str() != master)
        .map(|(id, val)| {
            let placement = val["clips"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .cloned()
                .unwrap_or_default();
            (id.clone(), placement)
        })
        .collect();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    (domain, dir, list)
}

#[test]
fn move_track_batch_moves_and_track_order_commit_atomically() {
    let (mut domain, dir, tracks) = open_seeded_multi("batch-move", 3);
    let ids: Vec<String> = tracks.iter().map(|(id, _)| id.clone()).collect();

    // Conflicting single + batch must be rejected loudly.
    let err = domain::plan(
        &domain,
        &call(
            "yeban_move_track",
            json!({ "trackId": ids[0], "newIndex": 2, "trackOrder": [ids[2], ids[1], ids[0]] }),
        ),
    );
    assert!(err.is_err(), "mutually exclusive args must fail");

    // Reorder all 3 tracks in a single call.
    let target = vec![ids[2].clone(), ids[0].clone(), ids[1].clone()];
    let resp = run_tool(
        &mut domain,
        "yeban_move_track",
        json!({ "trackOrder": target, "autoMerge": true }),
    );
    assert_eq!(resp["autoMerged"], json!(true));
    assert!(
        resp["proposal"]["opCount"].as_u64().unwrap_or(0) >= 1,
        "{resp}"
    );

    // Sequential batch `moves`.
    let resp2 = run_tool(
        &mut domain,
        "yeban_move_track",
        json!({
            "moves": [
                { "trackId": ids[2], "newIndex": 2 },
                { "trackId": ids[1], "newIndex": 0 }
            ],
            "autoMerge": true
        }),
    );
    assert_eq!(resp2["autoMerged"], json!(true));
    assert!(
        resp2["proposal"]["opCount"].as_u64().unwrap_or(0) >= 1,
        "{resp2}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn move_track_batch_same_index_member_is_disclosed_not_dropped() {
    // Mixed batch: the same-index member must be named in warnings, not
    // silently dropped with warnings=[] (ISS-MYC8E2JI-565B92).
    let (mut domain, dir, _tracks) = open_seeded_multi("batch-same-index-mixed", 4);
    let resp = run_tool(
        &mut domain,
        "yeban_move_track",
        json!({
            "moves": [
                { "trackIndex": 1, "newIndex": 1 },
                { "trackIndex": 0, "newIndex": 2 }
            ],
            "autoMerge": true
        }),
    );
    assert_eq!(resp["autoMerged"], json!(true), "{resp}");
    let warnings = resp["warnings"].as_array().expect("warnings array");
    let skipped: Vec<&Value> = warnings
        .iter()
        .filter(|w| w["code"] == json!("alreadyAtTargetIndex"))
        .collect();
    assert_eq!(skipped.len(), 1, "{resp}");
    assert_eq!(skipped[0]["moveIndex"], json!(0), "{resp}");
    assert_eq!(skipped[0]["field"], json!("moves[0]"), "{resp}");
    assert_eq!(skipped[0]["oldIndex"], json!(1), "{resp}");
    assert_eq!(skipped[0]["newIndex"], json!(1), "{resp}");
    assert_eq!(skipped[0]["skipped"], json!(true), "{resp}");
    assert!(
        skipped[0]["trackId"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "{resp}"
    );
    let _ = std::fs::remove_dir_all(&dir);

    // All-same-index batch: loud rejection naming every skipped member.
    let (domain, dir, _tracks) = open_seeded_multi("batch-same-index-all", 4);
    let err = domain::plan(
        &domain,
        &call(
            "yeban_move_track",
            json!({
                "moves": [
                    { "trackIndex": 1, "newIndex": 1 },
                    { "trackIndex": 2, "newIndex": 2 }
                ],
                "autoMerge": true
            }),
        ),
    )
    .expect_err("all-same-index batch must be rejected loudly");
    let debug = format!("{err:?}");
    assert!(debug.contains("alreadyAtTargetIndex"), "{debug}");
    assert!(debug.contains("skippedMoves"), "{debug}");
    assert!(debug.contains("skippedCount"), "{debug}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edit_notes_batch_track_ids_and_placement_ids_work() {
    let (mut domain, dir, tracks) = open_seeded_multi("batch-flags", 2);
    let track_ids: Vec<String> = tracks.iter().map(|(id, _)| id.clone()).collect();
    let resp = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_ids[0],
            "autoMerge": true,
            "ops": [
                { "kind": "setTrackMute", "trackIds": track_ids, "value": true },
                { "kind": "setTrackSolo", "trackIds": track_ids, "value": false }
            ]
        }),
    );
    assert_eq!(resp["autoMerged"], json!(true));
    assert_eq!(resp["proposal"]["opCount"].as_u64(), Some(4), "{resp}");

    let placement_id = tracks[0].1.clone();
    let resp2 = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_ids[0],
            "autoMerge": true,
            "ops": [
                { "kind": "setClipPlacementMuted", "trackId": track_ids[0], "placementIds": [placement_id], "muted": true },
                { "kind": "setClipPlacementSolo", "trackId": track_ids[0], "placementIds": [placement_id], "solo": false }
            ]
        }),
    );
    assert_eq!(resp2["autoMerged"], json!(true));
    assert_eq!(resp2["proposal"]["opCount"].as_u64(), Some(2), "{resp2}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_stems_dry_run_skips_render_and_score_only_overview_caches() {
    let (domain, dir, _tracks) = open_seeded_multi("stems-overview", 2);
    let out_dir = dir.join("stems-out");
    let preview = run_preview(
        &domain,
        "yeban_export_stems",
        json!({ "outDir": out_dir.to_string_lossy() }),
    );
    assert_eq!(preview["dryRun"], json!(true));
    assert_eq!(preview["renderSkipped"], json!(true));
    assert!(!out_dir.exists(), "dryRun preview must not create outDir");

    let ov1 = domain::plan(
        &domain,
        &call("get_song_overview", json!({ "scoreOnly": true })),
    )
    .expect("plan overview 1");
    let ov2 = domain::plan(
        &domain,
        &call("get_song_overview", json!({ "scoreOnly": true })),
    )
    .expect("plan overview 2");
    assert_eq!(ov1.describe(&domain).unwrap()["cacheHit"], json!(false));
    assert_eq!(ov2.describe(&domain).unwrap()["cacheHit"], json!(false));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn load_sfz_lazy_skips_sample_decoding() {
    let dir = scratch_dir("sfz-lazy");
    let sfz_path = dir.join("lazy.sfz");
    std::fs::write(
        &sfz_path,
        "<region> sample=nonexistent_lazy.wav lokey=60 hikey=60\n",
    )
    .expect("write sfz");
    let mut domain = Domain::new();
    let data = run_tool(
        &mut domain,
        "yeban_load_sfz",
        json!({ "path": sfz_path.to_string_lossy(), "lazy": true }),
    );
    assert_eq!(
        data["sampleFilesRead"],
        json!(false),
        "lazy load must not read PCM samples: {data}"
    );
    assert_eq!(
        data["sampleFramesLoaded"],
        json!(0),
        "lazy load must decode 0 PCM frames: {data}"
    );
    assert_eq!(
        data["regionDetails"][0]["sampleFileState"],
        json!("skippedDemandLoad"),
        "region must be marked skippedDemandLoad: {data}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
